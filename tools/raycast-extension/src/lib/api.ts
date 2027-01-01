// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export const ADDRESS = "https://api.chtly.com";

export interface Connection {
  address: string;
  apiKey: string;
}

export interface CallOptions {
  subAccountId?: string;
  operationId?: string;
  signal?: AbortSignal;
  timeoutMs?: number;
}

export type Problem = "address" | "key" | "sub-account" | "unreachable" | "right" | "approval" | "input" | "other";

interface ErrorBody {
  code: string;
  message?: string;
  fields?: { path: string; message: string }[];
  next?: string;
  approval?: { id: string; url?: string };
}

const TITLES: Record<Problem, string> = {
  address: "This Network Is in the Way",
  key: "madOps Didn't Accept the API Key",
  "sub-account": "Check the Sub-account",
  unreachable: "Can't Reach madOps",
  right: "This API Key May Not Do That",
  approval: "A Person Must Approve This in madOps",
  input: "madOps Didn't Accept This",
  other: "madOps Couldn't Do That",
};

export class MadopsError extends Error {
  readonly problem: Problem;
  readonly code?: string;
  readonly fields: { path: string; message: string }[];
  readonly approvalUrl?: string;
  readonly settled: boolean;

  constructor(
    problem: Problem,
    message: string,
    more: { code?: string; fields?: ErrorBody["fields"]; approvalUrl?: string; settled?: boolean } = {},
  ) {
    super(message);
    this.name = "MadopsError";
    this.problem = problem;
    this.code = more.code;
    this.fields = more.fields ?? [];
    this.approvalUrl = more.approvalUrl;
    this.settled = more.settled ?? false;
  }

  get title(): string {
    return TITLES[this.problem];
  }

  get fixedInPreferences(): boolean {
    return this.problem !== "input" && this.problem !== "approval" && this.problem !== "other";
  }
}

const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;
const READ_TIMEOUT_MS = 15_000;
const CHANGE_TIMEOUT_MS = 25_000;
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;

export function connectionOf(preferences: { apiKey: string }): Connection {
  const apiKey = preferences.apiKey.trim();
  if (!/^[\x21-\x7e]+$/.test(apiKey)) {
    throw new MadopsError("key", "The API key has a space or a character that keys never have. Copy it again.");
  }
  return { address: ADDRESS, apiKey };
}

export function subAccountIdsOf(raw: string | undefined): string[] {
  const given = raw?.trim() ?? "";
  const ids = [...new Set((given.match(UUID) ?? []).map((id) => id.toLowerCase()))];
  if (given !== "" && ids.length === 0) {
    throw new MadopsError(
      "sub-account",
      `"${given}" is not a Sub-account ID. Open the Sub-account in madOps and copy the part after /s/ in the address.`,
    );
  }
  return ids;
}

export function queryString(input: object): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(input)) {
    if (Array.isArray(value) && value.length === 0) params.append(key, "");
    for (const item of Array.isArray(value) ? (value as unknown[]) : [value]) {
      if (item !== undefined && item !== null) {
        params.append(key, typeof item === "string" ? item : JSON.stringify(item));
      }
    }
  }
  const text = params.toString();
  return text ? `?${text}` : "";
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

function answerOf(text: string): { data: unknown } | { error: ErrorBody } | undefined {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return undefined;
  }
  if (value === null || typeof value !== "object") return undefined;
  const error = (value as { error?: Partial<ErrorBody> | null }).error;
  if (error && typeof error === "object" && typeof error.code === "string") return { error: error as ErrorBody };
  return "data" in value ? { data: value.data } : undefined;
}

function refusal(body: ErrorBody, status: number): MadopsError {
  const message = body.message ?? `madOps answered ${status}.`;
  const more = {
    code: body.code,
    fields: body.fields,
    approvalUrl: body.approval?.url,
    settled: status < 500 && body.code !== "operation_in_progress",
  };
  if (message.includes("Sub-Account-Id")) {
    return new MadopsError(
      "sub-account",
      "This API key can't use that Sub-account. Check the Sub-account ID.",
      more,
    );
  }
  switch (body.code) {
    case "unauthenticated":
      return new MadopsError("key", message, more);
    case "forbidden": {
      const right = /scopes do not include \S+ \((.+)\)/.exec(message)?.[1];
      const said = right
        ? `It has no right to ${right}. Make a key that has it in madOps, under Settings, API keys.`
        : [message, body.next].filter(Boolean).join(" ");
      return new MadopsError("right", said, more);
    }
    case "closed_to_surface":
      return new MadopsError("right", [message, body.next].filter(Boolean).join(" "), more);
    case "approval_required":
      return new MadopsError("approval", message, more);
    case "invalid_input": {
      const fields = (body.fields ?? []).map((field) => field.message).filter((said) => said !== message);
      return new MadopsError("input", [message, ...new Set(fields)].join(" "), more);
    }
    case "operation_in_progress":
      return new MadopsError("other", "madOps is still working on this. Submit again in a moment.", more);
    default:
      return new MadopsError("other", [message, body.next].filter(Boolean).join(" "), more);
  }
}

const MAY_BE_SAVED = " It may have been saved. Submit it again as it is, and nothing is created twice.";

function unreached(address: string, error: unknown, change: boolean): MadopsError {
  const host = new URL(address).host;
  const cause = (error as { cause?: { code?: string; errors?: { code?: string }[] } }).cause;
  const code = cause?.code ?? cause?.errors?.[0]?.code ?? "";
  if (code === "ENOTFOUND" || code === "EAI_AGAIN") {
    return new MadopsError(
      "address",
      `There is no answer to the name ${host}. Check your internet connection.`,
      { code },
    );
  }
  if (/CERT|TLS|SSL|SELF_SIGNED|SIGNATURE/.test(code)) {
    return new MadopsError("address", `${host} has no valid security certificate here. Try another network.`, { code });
  }
  if (code === "ECONNREFUSED") {
    return new MadopsError(
      "unreachable",
      `Nothing answers at ${host}. madOps may be down: try again in a minute.`,
      { code },
    );
  }
  return new MadopsError(
    "unreachable",
    `The connection to ${host} failed.${change ? MAY_BE_SAVED : " Check your internet connection and try again."}`,
    { code },
  );
}

export async function callTool<T>(
  connection: Connection,
  tool: string,
  input: object,
  options: CallOptions = {},
): Promise<T> {
  const change = options.operationId !== undefined;
  const { address } = connection;
  const headers: Record<string, string> = {
    accept: "application/json",
    authorization: `Bearer ${connection.apiKey}`,
  };
  if (options.subAccountId) headers["Sub-Account-Id"] = options.subAccountId;
  let url = `${address}/api/${tool.split(".").join("/")}`;
  let body: string | undefined;
  if (options.operationId !== undefined) {
    headers["Operation-Id"] = options.operationId;
    headers["content-type"] = "application/json";
    body = JSON.stringify(input);
  } else {
    url += queryString(input);
  }

  const timeout = AbortSignal.timeout(options.timeoutMs ?? (change ? CHANGE_TIMEOUT_MS : READ_TIMEOUT_MS));
  const signal = options.signal ? AbortSignal.any([options.signal, timeout]) : timeout;
  const late = () =>
    new MadopsError("unreachable", `madOps didn't answer in time.${change ? MAY_BE_SAVED : " Try again in a minute."}`);

  for (let attempt = 0; ; attempt++) {
    if (attempt > 0) await sleep(250 * 2 ** (attempt - 1));
    options.signal?.throwIfAborted();
    if (timeout.aborted) throw late();
    let status: number;
    let text: string;
    try {
      const response = await fetch(url, { method: change ? "POST" : "GET", headers, body, signal, redirect: "manual" });
      status = response.status;
      text = await response.text();
    } catch (error) {
      options.signal?.throwIfAborted();
      if (timeout.aborted) throw late();
      const failure = unreached(address, error, change);
      if (failure.problem === "unreachable" && attempt < RETRIES) continue;
      throw failure;
    }
    const answer = answerOf(text);
    const running = answer && "error" in answer && answer.error.code === "operation_in_progress";
    if ((RETRY_STATUSES.has(status) || running) && attempt < RETRIES) continue;
    if (answer && "error" in answer) throw refusal(answer.error, status);
    if (answer && status < 300) return answer.data as T;
    if (status >= 500) {
      throw new MadopsError(
        "unreachable",
        `madOps is down or restarting (${status}).${change ? MAY_BE_SAVED : " Try again in a minute."}`,
      );
    }
    throw new MadopsError(
      "address",
      `Something other than madOps answered at ${new URL(address).host}. If this network has a sign-in page, sign in there first.`,
    );
  }
}
