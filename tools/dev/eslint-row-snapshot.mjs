// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import ts from 'typescript';

const TRANSPARENT = new Set(['json', 'parse', 'stringify', 'structuredClone']);

/** @param {ts.Expression} node */
function skipOuter(node) {
  let at = node;
  while (ts.isParenthesizedExpression(at) || ts.isAsExpression(at) || ts.isNonNullExpression(at) || ts.isSatisfiesExpression(at) || ts.isTypeAssertionExpression(at) || ts.isAwaitExpression(at)) {
    at = at.expression;
  }
  return at;
}

/** @param {ts.CallExpression} call */
function calleeName(call) {
  const callee = skipOuter(call.expression);
  if (ts.isIdentifier(callee)) return callee.text;
  if (ts.isPropertyAccessExpression(callee)) return callee.name.text;
  return null;
}

/** @param {ts.SignatureDeclaration} fn */
function returnsOf(fn) {
  /** @type {ts.Expression[]} */
  const out = [];
  const body = /** @type {{ body?: ts.Node }} */ (fn).body;
  if (!body) return out;
  if (!ts.isBlock(body)) return [/** @type {ts.Expression} */ (body)];
  /** @param {ts.Node} node */
  const visit = (node) => {
    if (ts.isFunctionLike(node)) return;
    if (ts.isReturnStatement(node) && node.expression) out.push(node.expression);
    ts.forEachChild(node, visit);
  };
  ts.forEachChild(body, visit);
  return out;
}

/** @param {ts.TypeChecker} checker */
function finder(checker) {
  /** @type {Set<ts.Node>} */
  const seen = new Set();

  /** @param {ts.Node} node */
  const declarationOf = (node) => {
    let symbol = checker.getSymbolAtLocation(node);
    if (symbol && symbol.flags & ts.SymbolFlags.Alias) symbol = checker.getAliasedSymbol(symbol);
    const decl = symbol?.valueDeclaration ?? symbol?.declarations?.[0];
    if (!decl || decl.getSourceFile().isDeclarationFile || decl.getSourceFile().fileName.includes('/node_modules/')) return null;
    return decl;
  };

  /**
   * @param {ts.Type} type
   * @returns {boolean}
   */
  const noRow = (type) => {
    if (type.isUnion()) return type.types.every((t) => t.flags & (ts.TypeFlags.Undefined | ts.TypeFlags.Null) || noRow(t));
    if (type.flags & ts.TypeFlags.TypeParameter) return false;
    if (namedState(type)) return true;
    const props = type.getProperties();
    if (props.length === 0) return checker.getIndexInfosOfType(type).length > 0;
    return props.every((p) => p.flags & ts.SymbolFlags.Optional);
  };

  /**
   * @param {ts.Type} type
   * @returns {boolean}
   */
  const namedState = (type) => {
    const alias = type.aliasSymbol?.getName();
    if (alias === 'Omit' || alias === 'Pick' || alias === 'Readonly') {
      const first = type.aliasTypeArguments?.[0];
      return first !== undefined && namedState(first);
    }
    return /State$/.test(alias ?? type.getSymbol()?.getName() ?? '');
  };

  /** @param {ts.Node} decl */
  const functionOf = (decl) => {
    if (ts.isFunctionDeclaration(decl) || ts.isMethodDeclaration(decl) || ts.isArrowFunction(decl) || ts.isFunctionExpression(decl)) return decl;
    if (ts.isVariableDeclaration(decl) && decl.initializer) {
      const init = skipOuter(decl.initializer);
      if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) return init;
    }
    return null;
  };

  /**
   * @param {ts.CallExpression} call
   * @param {number} depth
   * @returns {ts.Node | null}
   */
  const viaCall = (call, depth) => {
    const name = calleeName(call);
    if (name === 'rowSnapshot') return null;
    if (name !== null && TRANSPARENT.has(name)) {
      const first = call.arguments[0];
      return first ? whole(first, depth + 1) : null;
    }
    const decl = declarationOf(skipOuter(call.expression));
    const fn = decl && functionOf(decl);
    if (!fn || seen.has(fn)) return null;
    seen.add(fn);
    for (const answer of returnsOf(fn)) {
      const hit = whole(answer, depth + 1);
      if (hit) return hit;
    }
    return null;
  };

  /**
   * @param {ts.Expression} expr
   * @param {number} depth
   * @returns {ts.Node | null}
   */
  const whole = (expr, depth) => {
    if (depth > 8) return null;
    const at = skipOuter(expr);
    if (ts.isConditionalExpression(at)) return whole(at.whenTrue, depth + 1) ?? whole(at.whenFalse, depth + 1);
    if (ts.isBinaryExpression(at)) {
      const op = at.operatorToken.kind;
      if (op === ts.SyntaxKind.AmpersandAmpersandToken) return whole(at.right, depth + 1);
      if (op === ts.SyntaxKind.BarBarToken || op === ts.SyntaxKind.QuestionQuestionToken) return whole(at.right, depth + 1) ?? whole(at.left, depth + 1);
      return null;
    }
    if (ts.isObjectLiteralExpression(at)) {
      for (const p of at.properties) {
        if (!ts.isSpreadAssignment(p)) continue;
        const inner = skipOuter(p.expression);
        if (ts.isCallExpression(inner) && calleeName(inner) !== null && !TRANSPARENT.has(/** @type {string} */ (calleeName(inner)))) {
          const decl = declarationOf(skipOuter(inner.expression));
          if (decl && functionOf(decl)) {
            const hit = viaCall(inner, depth + 1);
            if (hit) return hit;
            continue;
          }
          return p;
        }
        if (ts.isObjectLiteralExpression(inner) || ts.isConditionalExpression(inner) || (ts.isBinaryExpression(inner) && inner.operatorToken.kind !== ts.SyntaxKind.EqualsToken)) {
          const hit = whole(inner, depth + 1);
          if (hit) return hit;
          continue;
        }
        if (noRow(checker.getTypeAtLocation(p.expression))) continue;
        if (ts.isIdentifier(inner)) {
          const decl = declarationOf(inner);
          if (decl && ts.isVariableDeclaration(decl) && decl.initializer && ts.isVariableDeclarationList(decl.parent) && decl.parent.flags & ts.NodeFlags.Const) {
            const init = skipOuter(decl.initializer);
            if (ts.isObjectLiteralExpression(init) || ts.isCallExpression(init)) {
              const hit = whole(init, depth + 1);
              if (hit) return hit;
              continue;
            }
          }
        }
        return p;
      }
      return null;
    }
    if (ts.isCallExpression(at)) return viaCall(at, depth);
    if (ts.isIdentifier(at)) {
      const decl = declarationOf(at);
      if (decl && ts.isVariableDeclaration(decl) && decl.initializer && ts.isVariableDeclarationList(decl.parent) && decl.parent.flags & ts.NodeFlags.Const) return whole(decl.initializer, depth + 1);
    }
    if ((ts.isIdentifier(at) || ts.isPropertyAccessExpression(at)) && rowTyped(checker.getTypeAtLocation(at))) return at;
    return null;
  };

  /**
   * @param {ts.Type} type
   * @returns {boolean}
   */
  const rowTyped = (type) => {
    if (type.isUnion()) return type.types.some((t) => rowTyped(t));
    const name = (type.aliasSymbol ?? type.getSymbol())?.getName() ?? '';
    return /Row$/.test(name);
  };

  return whole;
}

/**
 * @param {any} p
 * @param {string} name
 */
const named = (p, name) => p.type === 'Property' && !p.computed && ((p.key.type === 'Identifier' && p.key.name === name) || (p.key.type === 'Literal' && p.key.value === name));

/** @type {import('eslint').Rule.RuleModule} */
const rowSnapshot = {
  meta: {
    type: 'problem',
    docs: { description: "A line that snapshots a whole row names its relation with record-core's rowSnapshot" },
    schema: [],
    messages: {
      whole:
        "This Activity log snapshot is a whole row ({{spread}}, {{where}}), so a column it does not name reaches the line: name its relation with rowSnapshot('<schema>.<table>', value) from @mados/record-core, so the database masks the relation's bearer columns, or name each field the line keeps.",
    },
  },
  create(context) {
    const services = context.sourceCode.parserServices;
    if (!services?.program || !services.esTreeNodeToTSNodeMap) return {};
    const checker = services.program.getTypeChecker();
    const map = services.esTreeNodeToTSNodeMap;
    const root = context.cwd;

    /** @param {any} node */
    const check = (node) => {
      const tsNode = map.get(node);
      if (!tsNode) return;
      const hit = finder(checker)(/** @type {ts.Expression} */ (tsNode), 0);
      if (!hit) return;
      const file = hit.getSourceFile();
      const line = file.getLineAndCharacterOfPosition(hit.getStart()).line + 1;
      const rel = file.fileName.startsWith(root) ? file.fileName.slice(root.length + 1) : file.fileName;
      const text = hit.getText().replace(/\s+/g, ' ');
      context.report({ node, messageId: 'whole', data: { spread: text.length > 40 ? `${text.slice(0, 40)}...` : text, where: `${rel}:${line}` } });
    };

    return {
      ObjectExpression(node) {
        if (!node.properties.some((p) => named(p, 'recordKind'))) return;
        for (const p of node.properties) if ((named(p, 'before') || named(p, 'after')) && p.type === 'Property') check(p.value);
      },
      CallExpression(node) {
        if (node.callee.type !== 'Identifier' || node.callee.name !== 'changed' || node.arguments.length < 5) return;
        for (const arg of node.arguments.slice(3, 5)) {
          if (arg.type !== 'ObjectExpression') continue;
          for (const p of arg.properties) if (named(p, 'value') && p.type === 'Property') check(p.value);
        }
      },
    };
  },
};

export default rowSnapshot;
