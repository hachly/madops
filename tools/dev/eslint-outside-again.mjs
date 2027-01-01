// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

/** @param {import('typescript').Declaration} declaration */
const isToolContextOutside = (declaration) => /[\\/]platform[\\/]tools[\\/]src[\\/]define-tool\.ts$/.test(declaration.getSourceFile().fileName);

/** @type {import('eslint').Rule.RuleModule} */
const outsideAgain = {
  meta: {
    type: 'problem',
    docs: { description: "Every context.outside call says whether its work may run again after its process died (options.again)" },
    schema: [],
    messages: {
      undeclared:
        "This context.outside call does not say whether its work may run again once its process died: pass { again } as its second argument: 'reads' (it changes nothing outside), 'kept-answers' (what it changes goes through tool calls whose operations keep their answers), 'checks-first' (it asks the provider or the module's own claim before it acts, or the provider answers once whatever is asked again), or { never: '<why>' } when what it did cannot be found again, which a retry is told.",
    },
  },
  create(context) {
    const services = context.sourceCode.parserServices;
    const checker = services?.program && services.esTreeNodeToTSNodeMap ? services.program.getTypeChecker() : null;
    /** @param {import('estree').MemberExpression} callee */
    const isOutside = (callee) => {
      if (checker === null || !services?.esTreeNodeToTSNodeMap) return callee.object.type === 'Identifier' ? callee.object.name === 'context' : callee.object.type === 'MemberExpression' && !callee.object.computed && callee.object.property.type === 'Identifier' && callee.object.property.name === 'context';
      const symbol = checker.getSymbolAtLocation(services.esTreeNodeToTSNodeMap.get(callee.property));
      return (symbol?.declarations ?? []).some(isToolContextOutside);
    };
    return {
      CallExpression(node) {
        const { callee } = node;
        if (callee.type !== 'MemberExpression' || callee.computed || callee.property.type !== 'Identifier' || callee.property.name !== 'outside') return;
        if (!isOutside(callee)) return;
        const options = node.arguments[1];
        if (options !== undefined && options.type !== 'SpreadElement' && !(options.type === 'Identifier' && options.name === 'undefined')) return;
        context.report({ node, messageId: 'undeclared' });
      },
    };
  },
};

export default outsideAgain;
