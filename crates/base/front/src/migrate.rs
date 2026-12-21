// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use madops_base_core::collate::locale_compare;
use madops_base_core::db::{Database, Db, Param, pool};
use madops_base_core::error::Error;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::Config;

pub const APP_ROLE: &str = "mados_app";
pub const MIGRATOR_ROLE: &str = "mados_migrator";
const MIGRATION_LOCK: &str = "4706170727371";
const MIGRATIONS_SCHEMA: &str = "drizzle";

#[derive(Clone, Debug)]
pub struct MigrationSet {
    pub name: String,
    pub folder: PathBuf,
    pub table: String,
    pub after: Vec<String>,
}

fn fail(message: impl Into<String>) -> Error {
    Error::other(message.into())
}

pub fn workspace_root() -> Result<PathBuf, Error> {
    let from = std::env::current_dir().map_err(|e| fail(e.to_string()))?;
    let mut tried = vec![from.clone()];
    if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
        tried.push(dir);
    }
    for start in &tried {
        let mut dir = start.clone();
        loop {
            if dir.join("pnpm-workspace.yaml").exists() {
                return Ok(dir);
            }
            if !dir.pop() {
                break;
            }
        }
    }
    Err(fail(format!("no pnpm-workspace.yaml at or above {}", from.display())))
}

static PACKAGES_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^packages:\s*$").expect("packages line"));
static PACKAGE_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s+-\s+["']?([^"'#\s]+)["']?"#).expect("package item"));
static NOT_INDENTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\S").expect("not indented"));
static TABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^__[a-z0-9_]+$").expect("table name"));

fn utf16_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn package_dirs(root: &Path) -> Result<Vec<PathBuf>, Error> {
    let yaml = std::fs::read_to_string(root.join("pnpm-workspace.yaml")).map_err(|e| fail(e.to_string()))?;
    let mut globs = Vec::new();
    let mut in_packages = false;
    for line in yaml.split('\n') {
        if PACKAGES_LINE.is_match(line) {
            in_packages = true;
            continue;
        }
        if in_packages {
            if let Some(found) = PACKAGE_ITEM.captures(line) {
                globs.push(found[1].to_owned());
            } else if NOT_INDENTED.is_match(line) {
                in_packages = false;
            }
        }
    }
    let mut dirs = Vec::new();
    for glob in globs {
        if let Some(parent) = glob.strip_suffix("/*") {
            let parent = root.join(parent);
            if !parent.exists() {
                continue;
            }
            let mut entries: Vec<String> = std::fs::read_dir(&parent).map_err(|e| fail(e.to_string()))?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            entries.sort_by(|a, b| utf16_order(a, b));
            for entry in entries {
                let dir = parent.join(entry);
                if dir.is_dir() && dir.join("package.json").exists() {
                    dirs.push(dir);
                }
            }
        } else if root.join(&glob).join("package.json").exists() {
            dirs.push(root.join(glob));
        }
    }
    Ok(dirs)
}

fn relative(root: &Path, dir: &Path) -> String {
    dir.strip_prefix(root).map_or_else(|_| dir.display().to_string(), |p| p.display().to_string())
}

pub fn migration_sets(root: &Path) -> Result<Vec<MigrationSet>, Error> {
    let mut sets = Vec::new();
    for dir in package_dirs(root)? {
        let text = std::fs::read_to_string(dir.join("package.json")).map_err(|e| fail(e.to_string()))?;
        let manifest: Value = serde_json::from_str(&text).map_err(|e| fail(e.to_string()))?;
        let name = manifest.get("name").and_then(Value::as_str).map_or_else(|| relative(root, &dir), str::to_owned);
        let folder = dir.join("migrations");
        let declared = manifest.get("mados").and_then(|m| m.get("migrations")).filter(|d| madops_base_core::js::truthy(d)).cloned();
        let Some(declared) = declared else {
            if folder.exists() {
                return Err(fail(format!("{name} has a migrations folder but no \"mados.migrations\" in its package.json")));
            }
            continue;
        };
        if !folder.join("meta").join("_journal.json").exists() {
            return Err(fail(format!("{name} declares migrations but has no migrations/meta/_journal.json")));
        }
        let table = match declared.get("table").and_then(Value::as_str) {
            Some(table) if TABLE.is_match(table) => table.to_owned(),
            _ => return Err(fail(format!("{name}: mados.migrations.table must look like \"__name_migrations\""))),
        };
        let after = match declared.get("after") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) if items.iter().all(Value::is_string) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            Some(_) => return Err(fail(format!("{name}: mados.migrations.after must be a list of package names"))),
        };
        sets.push(MigrationSet { name, folder, table, after });
    }

    let names: BTreeSet<String> = sets.iter().map(|s| s.name.clone()).collect();
    let mut tables: BTreeMap<String, String> = BTreeMap::new();
    for set in &sets {
        if let Some(other) = tables.get(&set.table) {
            return Err(fail(format!("{} and {other} share the journal table {}", set.name, set.table)));
        }
        tables.insert(set.table.clone(), set.name.clone());
        for dep in &set.after {
            if !names.contains(dep) {
                return Err(fail(format!("{} runs after {dep}, which declares no migrations", set.name)));
            }
        }
    }

    let mut ordered = Vec::new();
    let mut placed: BTreeSet<String> = BTreeSet::new();
    let mut remaining = sets;
    remaining.sort_by(|a, b| locale_compare(&a.name, &b.name));
    while !remaining.is_empty() {
        let Some(index) = remaining.iter().position(|s| s.after.iter().all(|dep| placed.contains(dep))) else {
            return Err(fail(format!("migrations depend on each other in a circle: {}", remaining.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "))));
        };
        let next = remaining.remove(index);
        placed.insert(next.name.clone());
        ordered.push(next);
    }
    Ok(ordered)
}

struct Migration {
    tag: String,
    sql: Vec<String>,
    folder_millis: Value,
    hash: String,
    checksum: String,
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// A migration's SQL without whole-line comments, blank lines or trailing spaces, so a comment
/// edited in an applied migration is not a change, while any statement edited is.
pub fn checksum(query: &str) -> String {
    let kept: Vec<&str> = query
        .split('\n')
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && (!line.trim_start().starts_with("--") || line.trim_start().starts_with("--> statement-breakpoint")))
        .collect();
    sha256_hex(&kept.join("\n"))
}

fn read_migration_files(folder: &Path) -> Result<Vec<Migration>, Error> {
    let journal_path = folder.join("meta").join("_journal.json");
    if !journal_path.exists() {
        return Err(fail("Can't find meta/_journal.json file"));
    }
    let journal: Value = serde_json::from_str(&String::from_utf8_lossy(&std::fs::read(&journal_path).map_err(|e| fail(e.to_string()))?)).map_err(|e| fail(e.to_string()))?;
    let mut out = Vec::new();
    for entry in journal.get("entries").and_then(Value::as_array).cloned().unwrap_or_default() {
        let tag = match entry.get("tag") {
            Some(Value::String(tag)) => tag.clone(),
            Some(other) => other.to_string(),
            None => "undefined".to_owned(),
        };
        let path = format!("{}/{tag}.sql", folder.display());
        let Ok(bytes) = std::fs::read(&path) else { return Err(fail(format!("No file {path} found in {} folder", folder.display()))) };
        let query = String::from_utf8_lossy(&bytes).into_owned();
        out.push(Migration {
            tag,
            sql: query.split("--> statement-breakpoint").map(str::to_owned).collect(),
            folder_millis: entry.get("when").cloned().unwrap_or(Value::Null),
            hash: sha256_hex(&query),
            checksum: checksum(&query),
        });
    }
    Ok(out)
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn millis(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => s.trim().parse().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

async fn drizzle_migrate(db: &Db, set: &MigrationSet) -> Result<(), Error> {
    let migrations = read_migration_files(&set.folder)?;
    let table = format!("{}.{}", quoted(MIGRATIONS_SCHEMA), quoted(&set.table));
    db.batch(&format!("CREATE SCHEMA IF NOT EXISTS {}", quoted(MIGRATIONS_SCHEMA))).await?;
    db.batch(&format!("\n\t\t\tCREATE TABLE IF NOT EXISTS {table} (\n\t\t\t\tid SERIAL PRIMARY KEY,\n\t\t\t\thash text NOT NULL,\n\t\t\t\tcreated_at bigint\n\t\t\t)\n\t\t")).await?;
    db.batch(&format!("ALTER TABLE {table} ADD COLUMN IF NOT EXISTS checksum text")).await?;
    let last = db.query_opt(&format!("select id, hash, created_at from {table} order by created_at desc limit 1"), &[]).await?;
    let last_millis = last.map(|row| row.str("created_at").map_or(0.0, |text| text.parse::<f64>().unwrap_or(f64::NAN)));
    db.batch("begin").await?;
    let run = async {
        let applied = db.query(&format!("select id, created_at::text as at, checksum from {table}"), &[]).await?;
        for migration in &migrations {
            let when = millis(&migration.folder_millis);
            let row = applied.iter().find(|row| row.str("at").and_then(|at| at.parse::<f64>().ok()) == Some(when));
            if let Some(row) = row {
                match row.str("checksum") {
                    Some(recorded) if recorded != migration.checksum => {
                        return Err(fail(format!(
                            "migration {} changed after it was applied (checksum {} applied, {} now). Put it back as it was and make the change in a new migration.",
                            migration.tag, recorded, migration.checksum
                        )));
                    }
                    Some(_) => {}
                    None => {
                        db.query(&format!("update {table} set checksum = $1 where id = $2"), &[Param::Text(migration.checksum.clone()), Param::from_value(&row.value("id"))]).await?;
                    }
                }
                continue;
            }
            if last_millis.is_some_and(|at| at >= when) {
                return Err(fail(format!(
                    "migration {} is older than the last one applied and was never applied. Give it a later \"when\" in meta/_journal.json than every applied migration.",
                    migration.tag
                )));
            }
            for statement in &migration.sql {
                db.batch(statement).await?;
            }
            db.query(
                &format!("insert into {table} (\"hash\", \"created_at\", \"checksum\") values($1, $2, $3)"),
                &[Param::Text(migration.hash.clone()), Param::from_value(&migration.folder_millis), Param::Text(migration.checksum.clone())],
            )
            .await?;
        }
        Ok::<(), Error>(())
    };
    match run.await {
        Ok(()) => {
            db.batch("commit").await?;
            Ok(())
        }
        Err(error) => {
            db.batch("rollback").await?;
            Err(error)
        }
    }
}

async fn connect(url: &str, application_name: &str) -> Result<(Database, Db), Error> {
    let made = pool(url, 1, application_name).map_err(|e| fail(e.to_string()))?;
    let db = Database::borrow(&made).await?.with_query_timeout(std::time::Duration::from_secs(30 * 60));
    db.batch("SET lock_timeout = '500ms'").await?;
    Ok((Database::new(made.clone(), made.clone(), made), db))
}

pub async fn ensure_roles(admin_url: &str, root: &Path) -> Result<(), Error> {
    let sql = std::fs::read_to_string(root.join("packages/platform/db/migrations/bootstrap/roles.sql")).map_err(|e| fail(e.to_string()))?;
    let (_pool, db) = connect(admin_url, "").await?;
    db.query("SELECT pg_advisory_lock($1)", &[Param::Text(MIGRATION_LOCK.into())]).await?;
    db.batch(&sql).await?;
    Ok(())
}

async fn refuse_musl_collation(db: &Db) -> Result<(), Error> {
    let found = db
        .query_opt(
            "SELECT datname AS name, datcollate AS collate, version() LIKE '%-linux-gnu%' AS glibc FROM pg_database
      WHERE datname = current_database() AND datlocprovider = 'c' AND datcollate NOT IN ('C', 'POSIX') AND datcollversion IS NULL",
            &[],
        )
        .await?;
    if let Some(found) = found.filter(|row| row.bool("glibc") == Some(true)) {
        return Err(fail(format!(
            "database {} sorts text by its {} locale as musl (the alpine image) did, which this glibc server reads differently, so its text indexes no longer match. Start this server on a new data volume (compose.yaml names one), then make the database again (pnpm db:worktree create).",
            found.string("name"),
            found.string("collate")
        )));
    }
    Ok(())
}

pub async fn migrate_database(migrator_url: &str, sets: &[MigrationSet]) -> Result<Vec<String>, Error> {
    let (_pool, db) = connect(migrator_url, "").await?;
    refuse_musl_collation(&db).await?;
    db.query("SELECT pg_advisory_lock($1)", &[Param::Text(MIGRATION_LOCK.into())]).await?;
    let work = async {
        for set in sets {
            if let Err(error) = drizzle_migrate(&db, set).await {
                return Err(fail(format!("{}: {error}", set.name)));
            }
        }
        if sets.iter().any(|set| set.name == "@mados/db") {
            db.batch("SELECT tenancy.defer_foreign_keys()").await?;
            db.batch("SELECT tenancy.hoist_policy_calls()").await?;
            db.batch("BEGIN").await?;
            match madops_base_core::secrets::seal_staged_secrets(&db).await {
                Ok(_) => db.batch("COMMIT").await?,
                Err(error) => {
                    db.batch("ROLLBACK").await?;
                    return Err(fail(format!("sealing staged secrets: {error}")));
                }
            }
        }
        Ok(())
    };
    let out = work.await;
    db.query("SELECT pg_advisory_unlock($1)", &[Param::Text(MIGRATION_LOCK.into())]).await?;
    out?;
    Ok(sets.iter().map(|s| s.name.clone()).collect())
}

fn on_database(url: &str, name: &str) -> Result<String, Error> {
    let mut parsed = reqwest::Url::parse(url).map_err(|e| fail(e.to_string()))?;
    parsed.set_path(&format!("/{}", madops_base_core::js::encode_uri_component(name)));
    Ok(parsed.to_string())
}

async fn ensure_database(admin: &Db, name: &str) -> Result<bool, Error> {
    if admin.query_opt("SELECT 1 FROM pg_database WHERE datname = $1", &[Param::Text(name.into())]).await?.is_some() {
        return Ok(false);
    }
    let quoted = quoted(name);
    if let Err(error) = admin.batch(&format!("CREATE DATABASE {quoted} TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin LOCALE 'C.UTF-8'")).await {
        if error.code() != Some("22023") {
            return Err(error.into());
        }
        admin.batch(&format!("CREATE DATABASE {quoted} TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8' LC_COLLATE 'C' LC_CTYPE 'C'")).await?;
    }
    Ok(true)
}

async fn set_password(admin: &Db, role: &str, password: &str) -> Result<(), Error> {
    let row = admin.query_opt("SELECT format('ALTER ROLE %I WITH LOGIN PASSWORD %L', $1::text, $2::text) AS sql", &[Param::Text(role.into()), Param::Text(password.into())]).await?;
    let Some(sql) = row.and_then(|r| r.str("sql")).filter(|s| !s.is_empty()) else { return Err(fail(format!("could not write the password statement for {role}"))) };
    admin.batch(&sql).await?;
    Ok(())
}

pub struct MigrateReport {
    pub created: Vec<String>,
    pub roles: &'static str,
    pub packages: Vec<String>,
}

impl MigrateReport {
    pub fn fields(&self) -> Value {
        json!({ "created": self.created, "roles": self.roles, "packages": self.packages })
    }
}

pub async fn migrate(config: &Config) -> Result<MigrateReport, Error> {
    let root = workspace_root()?;
    let mut created = Vec::new();
    let mut roles = "not-managed";
    if let Some(admin) = &config.database.admin {
        let name = &config.database.name;
        {
            let (_pool, client) = connect(admin, "mados-migrate").await?;
            if ensure_database(&client, name).await? {
                created.push(name.clone());
            }
        }
        let on_cell = on_database(admin, name)?;
        ensure_roles(&on_cell, &root).await?;
        roles = "ensured";
        {
            let (_pool, client) = connect(&on_cell, "mados-migrate").await?;
            for (role, variable) in [(MIGRATOR_ROLE, "MADOS_DB_MIGRATOR_PASSWORD"), (APP_ROLE, "MADOS_DB_APP_PASSWORD")] {
                if let Some(password) = config.env(variable).filter(|p| !p.is_empty()) {
                    set_password(&client, role, password).await?;
                }
            }
            client.batch("CREATE EXTENSION IF NOT EXISTS pg_trgm").await?;
        }
        if let Some(zitadel_password) = config.env("MADOS_DB_ZITADEL_PASSWORD").filter(|p| !p.is_empty()) {
            {
                let (_pool, client) = connect(admin, "mados-migrate").await?;
                client.batch("DO $$ BEGIN CREATE ROLE zitadel LOGIN; EXCEPTION WHEN duplicate_object THEN NULL; END $$").await?;
                set_password(&client, "zitadel", zitadel_password).await?;
                if ensure_database(&client, "zitadel").await? {
                    created.push("zitadel".to_owned());
                }
                client.batch("GRANT CONNECT, CREATE, TEMPORARY ON DATABASE zitadel TO zitadel").await?;
            }
            let (_pool, client) = connect(&on_database(admin, "zitadel")?, "mados-migrate").await?;
            client.batch("GRANT USAGE, CREATE ON SCHEMA public TO zitadel").await?;
        }
    }
    let sets = migration_sets(&root)?;
    let packages = migrate_database(&config.database.migrator, &sets).await?;
    prepare_migrated(&config.database.migrator).await?;
    let journal = pool(&config.database.migrator, 1, "mados-migrate").map_err(|e| fail(e.to_string()))?;
    let gaps = madops_base_kit::journal_gaps(&journal, None).await?;
    if !gaps.unapplied.is_empty() {
        return Err(fail(format!("the recovery journal keeps {} with no applier, so a restore would not apply them again", gaps.unapplied.join(", "))));
    }
    Ok(MigrateReport { created, roles, packages })
}

async fn prepare_migrated(migrator: &str) -> Result<(), Error> {
    let (_pool, db) = connect(migrator, "mados-migrate").await?;
    db.batch(&format!(
        "CREATE TABLE IF NOT EXISTS {schema}.__migrated (id boolean PRIMARY KEY DEFAULT true CHECK (id), fingerprint text NOT NULL, version text NOT NULL, at timestamptz NOT NULL DEFAULT now());
         DO $$ BEGIN IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{APP_ROLE}') THEN
           GRANT USAGE ON SCHEMA {schema} TO {APP_ROLE}; GRANT SELECT ON {schema}.__migrated TO {APP_ROLE};
         END IF; END $$",
        schema = quoted(MIGRATIONS_SCHEMA)
    ))
    .await?;
    Ok(())
}

/// Records the fingerprint of what the migrate job just did (MADOS_MIGRATED: the migrations,
/// the migrator and the job's settings deploy.sh found), which /health reads back, so a deploy
/// skips the job only when this database already holds the fingerprint it would record.
pub async fn record_migrated(migrator: &str, fingerprint: &str, version: &str) -> Result<(), Error> {
    let (_pool, db) = connect(migrator, "mados-migrate").await?;
    db.query(
        &format!("INSERT INTO {}.__migrated (fingerprint, version) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET fingerprint = $1, version = $2, at = now()", quoted(MIGRATIONS_SCHEMA)),
        &[Param::Text(fingerprint.to_owned()), Param::Text(version.to_owned())],
    )
    .await?;
    Ok(())
}

pub async fn rewrap_secrets(migrator: &str) -> Result<usize, Error> {
    let (_pool, db) = connect(migrator, "mados-migrate").await?;
    db.batch("BEGIN").await?;
    match madops_base_core::secrets::rewrap_data_keys(&db).await {
        Ok(rewrapped) => {
            db.batch("COMMIT").await?;
            Ok(rewrapped)
        }
        Err(error) => {
            db.batch("ROLLBACK").await?;
            Err(error)
        }
    }
}

pub async fn install_host_missing(migrator: &str, host: &str) -> Result<bool, Error> {
    let (_pool, db) = connect(migrator, "mados-migrate").await?;
    Ok(db.query_opt("SELECT 1 FROM identity.hosts WHERE host = $1 AND removed_at IS NULL", &[Param::Text(host.into())]).await?.is_none())
}
