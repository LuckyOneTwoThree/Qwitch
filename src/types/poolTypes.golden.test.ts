import { describe, expect, it } from "vitest";
import * as ts from "typescript";
import poolTypesSource from "./pool.ts?raw";
import rawFixture from "../data/__fixtures__/poolTypes.golden.json";

type TypeShape =
  | "string"
  | "number"
  | "boolean"
  | "agent_id"
  | "unknown"
  | { array: TypeShape }
  | { record: TypeShape }
  | { ref: string }
  | { enum: string[] };

interface FieldShape {
  type: TypeShape;
  optional: boolean;
  nullable: boolean;
}

interface ObjectShape {
  kind: "object";
  fields: Record<string, FieldShape>;
}

interface EnumShape {
  kind: "enum";
  values: string[];
}

type TypeContract = ObjectShape | EnumShape;

interface GoldenFixture {
  note: string;
  types: Record<string, TypeContract>;
}

const fixture = rawFixture as unknown as GoldenFixture;

/**
 * 前端独有的导出：不参与 Rust 类型形状比对，但必须在这里显式登记，
 * 这样 `pool.ts` 新增导出时不会被静默漏掉。
 */
const FRONTEND_ONLY_TYPES: Record<string, string> = {
  BuiltinAgentId:
    "前端内置 Agent 联合类型包含入口插件 id（claude_code/minimax_code），Rust 侧内置封闭枚举 TargetAgentId 只含桌面/CLI 内置 Agent，其余走开放 AgentId；字段级统一按 agent_id 比对",
  TargetAgentId:
    "前端开放 Agent 标识（BuiltinAgentId | string），Rust 字段使用 AgentId；字段级统一按 agent_id 比对",
  PoolSceneTemplate: "仅前端 mock/模板使用，无 Rust 对应结构",
  TrayNavigateTarget: "托盘导航事件载荷，Rust 侧以 serde_json::json! 动态构造，无结构体",
};

/**
 * 已知的存量差异白名单。
 *
 * 这些是当前代码里已经存在的「前端类型比 Rust 线格式更宽松/更窄」写法，
 * 不属于本次漂移检测要顺手修的范围；按字段逐条登记，任何新增字段或既有字段
 * 改变差异形态都会让测试失败。清理存量后可逐条删除。
 */
const TS_OPTIONAL_FOR_RUST_NULLABLE = new Set([
  // Rust `Option<T>`（未 skip）序列化为必填可空字段，前端历史写法用 `?:`。
  "AgentBinding.driftReason",
  "AgentBinding.lastHitAt",
  "AgentBinding.proxyWarning",
  "AgentBinding.restartHint",
  "AgentBindingOptions.claudeIsolatedTwin",
  "AgentBindingOptions.codexPreserveTable",
  "AgentBindingOptions.dshDualCredsWritten",
  "AgentBindingOptions.opencodeSchemaVersion",
  "PoolMember.accountStatus",
  "PoolMember.codeArtsMode",
  "PoolMember.cooldownUntilMs",
  "PoolMember.isActiveOnClient",
  "PoolMember.lastLatencyMs",
  "PoolModelPolicy.claudeAliasId",
  "PoolModelPolicy.defaultThinking",
  "RoutingAttempt.tier",
  "RunPoolSimulationInput.sessionKey",
  "RunPoolSimulationResult.cooledMemberId",
  "UpstreamAccountCandidate.codeArtsMode",
  "UpstreamAccountCandidate.isActiveOnClient",
]);

const TS_OPTIONAL_FOR_RUST_REQUIRED = new Set([
  // Rust 总是序列化该字段（部分带 `#[serde(default)]`），前端按旧版本兼容写成可选。
  "AgentBinding.requiresRestartOnGatewayChange",
  "PoolMember.quotaSortValue",
  "RoutingTraceItem.cacheReadTokens",
  "RoutingTraceItem.cacheWriteTokens",
  "RoutingTraceItem.durationMs",
  "RoutingTraceItem.finalAccountId",
  "RoutingTraceItem.inputTokens",
  "RoutingTraceItem.outputTokens",
  "RoutingTraceItem.reasoningTokens",
  "RoutingTraceItem.usageSource",
  "UpstreamAccountCandidate.modelOptions",
  "UpstreamAccountCandidate.quotaSortValue",
  "UpstreamModelOption.isFree",
]);

const TS_NARROW_ENUM_FOR_RUST_STRING = new Set([
  // Rust 侧仍是 String，前端收窄为已知字面量联合；Rust 新增取值时需同步前端。
  "AgentBindingOptions.opencodeSchemaVersion",
  "GatewayRuntimeState.bridgeRuntime",
  "PoolMember.accountStatus",
  "PoolModelPolicy.defaultThinking",
  "UpstreamAccountCandidate.accountStatus",
]);

const RUST_ONLY_FIELDS = new Set([
  // 后端已序列化但前端类型未声明（当前前端未消费）。
  "AgentBindingOptions.pendingRestartPids",
  "AgentExposedModel.contextWindow",
  "AgentExposedModel.maxOutputTokens",
  "AgentExposedModel.supportsReasoning",
  "RoutingTraceItem.simulated",
  "UpstreamModelOption.reasoningLevelIds",
  "UpstreamModelOption.reasoningLevels",
  "UpstreamModelOption.upstreamModelName",
]);

const TS_ONLY_FIELDS = new Set([
  // 前端在创建/装配池成员时从候选账号带入的展示字段，Rust PoolMember 尚未持久化。
  "PoolMember.quotaTextKey",
  "PoolMember.quotaTextParams",
]);

type Diff =
  | { kind: "ts-missing-type"; type: string }
  | { kind: "ts-extra-type"; type: string }
  | { kind: "kind-mismatch"; type: string; rust: string; ts: string }
  | { kind: "enum-values"; type: string; rust: string[]; ts: string[] }
  | { kind: "ts-missing-field"; type: string; field: string }
  | { kind: "ts-extra-field"; type: string; field: string }
  | { kind: "type-mismatch"; type: string; field: string; rust: TypeShape; ts: TypeShape }
  | { kind: "optional-mismatch"; type: string; field: string; rust: boolean; ts: boolean }
  | { kind: "nullable-mismatch"; type: string; field: string; rust: boolean; ts: boolean };

function exported(node: ts.Node): boolean {
  return Boolean(
    ts.canHaveModifiers(node) &&
      ts.getModifiers(node)?.some((m) => m.kind === ts.SyntaxKind.ExportKeyword)
  );
}

function propertyName(name: ts.PropertyName): string {
  if (ts.isIdentifier(name) || ts.isStringLiteral(name) || ts.isNumericLiteral(name)) {
    return name.text;
  }
  throw new Error(`不支持的属性名: ${name.getText()}`);
}

function stringLiteralValues(node: ts.TypeNode): string[] | null {
  if (!ts.isUnionTypeNode(node)) {
    if (ts.isLiteralTypeNode(node) && ts.isStringLiteral(node.literal)) {
      return [node.literal.text];
    }
    return null;
  }
  const values: string[] = [];
  for (const member of node.types) {
    if (!ts.isLiteralTypeNode(member) || !ts.isStringLiteral(member.literal)) {
      return null;
    }
    values.push(member.literal.text);
  }
  return values;
}

function normalizeTypeNode(
  node: ts.TypeNode,
  aliases: Map<string, ts.TypeNode>,
  interfaces: Map<string, ts.InterfaceDeclaration>,
  resolving: Set<string>
): { type: TypeShape; optional: boolean; nullable: boolean } {
  if (ts.isParenthesizedTypeNode(node)) {
    return normalizeTypeNode(node.type, aliases, interfaces, resolving);
  }

  if (ts.isUnionTypeNode(node)) {
    let nullable = false;
    let optional = false;
    const remaining: ts.TypeNode[] = [];
    for (const member of node.types) {
      if (
        ts.isLiteralTypeNode(member) &&
        member.literal.kind === ts.SyntaxKind.NullKeyword
      ) {
        nullable = true;
      } else if (member.kind === ts.SyntaxKind.UndefinedKeyword) {
        optional = true;
      } else {
        remaining.push(member);
      }
    }
    if (remaining.length === 1) {
      const inner = normalizeTypeNode(remaining[0], aliases, interfaces, resolving);
      return {
        type: inner.type,
        optional: optional || inner.optional,
        nullable: nullable || inner.nullable,
      };
    }
    if (
      remaining.length > 0 &&
      remaining.every(
        (member) => ts.isLiteralTypeNode(member) && ts.isStringLiteral(member.literal)
      )
    ) {
      const literals = remaining.map(
        (member) => (member as ts.LiteralTypeNode).literal as ts.StringLiteral
      );
      return {
        type: { enum: literals.map((lit) => lit.text).sort() },
        optional,
        nullable,
      };
    }
    throw new Error(`不支持的联合类型: ${node.getText()}`);
  }

  if (ts.isLiteralTypeNode(node)) {
    if (ts.isStringLiteral(node.literal)) {
      return { type: { enum: [node.literal.text] }, optional: false, nullable: false };
    }
    throw new Error(`不支持的字符串字面量类型: ${node.getText()}`);
  }

  if (ts.isArrayTypeNode(node)) {
    const inner = normalizeTypeNode(node.elementType, aliases, interfaces, resolving);
    return {
      type: { array: inner.type },
      optional: inner.optional,
      nullable: inner.nullable,
    };
  }

  if (ts.isIntersectionTypeNode(node)) {
    const hasString = node.types.some((t) => t.kind === ts.SyntaxKind.StringKeyword);
    if (hasString) {
      return { type: "string", optional: false, nullable: false };
    }
    throw new Error(`不支持的交集类型: ${node.getText()}`);
  }

  if (ts.isTypeReferenceNode(node)) {
    const name = node.typeName.getText();
    if (name === "Array") {
      const arg = node.typeArguments?.[0];
      if (!arg) throw new Error("Array 缺少类型参数");
      const inner = normalizeTypeNode(arg, aliases, interfaces, resolving);
      return { type: { array: inner.type }, optional: inner.optional, nullable: inner.nullable };
    }
    if (name === "Record") {
      const value = node.typeArguments?.[1];
      if (!value) throw new Error("Record 缺少值类型参数");
      const inner = normalizeTypeNode(value, aliases, interfaces, resolving);
      return { type: { record: inner.type }, optional: inner.optional, nullable: inner.nullable };
    }
    if (name === "TargetAgentId") {
      return { type: "agent_id", optional: false, nullable: false };
    }
    if (interfaces.has(name)) {
      return { type: { ref: name }, optional: false, nullable: false };
    }
    const alias = aliases.get(name);
    if (alias) {
      if (resolving.has(name)) {
        throw new Error(`类型别名循环引用: ${name}`);
      }
      resolving.add(name);
      const resolved = normalizeTypeNode(alias, aliases, interfaces, resolving);
      resolving.delete(name);
      return resolved;
    }
    throw new Error(`未登记的类型引用: ${name}`);
  }

  switch (node.kind) {
    case ts.SyntaxKind.StringKeyword:
      return { type: "string", optional: false, nullable: false };
    case ts.SyntaxKind.NumberKeyword:
      return { type: "number", optional: false, nullable: false };
    case ts.SyntaxKind.BooleanKeyword:
      return { type: "boolean", optional: false, nullable: false };
    case ts.SyntaxKind.AnyKeyword:
    case ts.SyntaxKind.UnknownKeyword:
      return { type: "unknown", optional: false, nullable: false };
    default:
      throw new Error(`不支持的类型节点: ${node.getText()}`);
  }
}

function extractTypeContract(): {
  types: Record<string, TypeContract>;
  exportedNames: string[];
} {
  const sourceFile = ts.createSourceFile(
    "pool.ts",
    poolTypesSource,
    ts.ScriptTarget.Latest,
    true
  );
  const interfaces = new Map<string, ts.InterfaceDeclaration>();
  const aliases = new Map<string, ts.TypeNode>();
  const exportedNames: string[] = [];

  for (const statement of sourceFile.statements) {
    if (!exported(statement)) continue;
    if (ts.isInterfaceDeclaration(statement)) {
      interfaces.set(statement.name.text, statement);
      exportedNames.push(statement.name.text);
    } else if (ts.isTypeAliasDeclaration(statement)) {
      aliases.set(statement.name.text, statement.type);
      exportedNames.push(statement.name.text);
    }
  }

  const types: Record<string, TypeContract> = {};

  for (const [name, declaration] of interfaces) {
    if (FRONTEND_ONLY_TYPES[name]) continue;
    const fields: Record<string, FieldShape> = {};
    for (const member of declaration.members) {
      if (!ts.isPropertySignature(member)) {
        throw new Error(`${name} 存在非属性成员: ${member.getText()}`);
      }
      if (!member.type) {
        throw new Error(`${name}.${propertyName(member.name)} 缺少类型`);
      }
      const fieldName = propertyName(member.name);
      const normalized = normalizeTypeNode(member.type, aliases, interfaces, new Set());
      fields[fieldName] = {
        type: normalized.type,
        optional: Boolean(member.questionToken) || normalized.optional,
        nullable: normalized.nullable,
      };
    }
    const sortedFields = Object.fromEntries(
      Object.entries(fields).sort(([a], [b]) => a.localeCompare(b))
    );
    types[name] = { kind: "object", fields: sortedFields };
  }

  for (const [name, typeNode] of aliases) {
    if (FRONTEND_ONLY_TYPES[name]) continue;
    const values = stringLiteralValues(typeNode);
    if (!values) {
      throw new Error(`类型别名 ${name} 不是字符串字面量联合，无法生成枚举形状`);
    }
    types[name] = { kind: "enum", values: [...values].sort() };
  }

  return {
    types: Object.fromEntries(Object.entries(types).sort(([a], [b]) => a.localeCompare(b))),
    exportedNames: exportedNames.sort(),
  };
}

function deepEqual(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function isEnumShape(shape: TypeShape): shape is { enum: string[] } {
  return typeof shape === "object" && shape !== null && "enum" in shape;
}

function collectDiffs(extracted: Record<string, TypeContract>): Diff[] {
  const diffs: Diff[] = [];
  const allTypeNames = new Set([...Object.keys(fixture.types), ...Object.keys(extracted)]);

  for (const typeName of [...allTypeNames].sort()) {
    const rustType = fixture.types[typeName];
    const tsType = extracted[typeName];
    if (!rustType) {
      diffs.push({ kind: "ts-extra-type", type: typeName });
      continue;
    }
    if (!tsType) {
      diffs.push({ kind: "ts-missing-type", type: typeName });
      continue;
    }
    if (rustType.kind !== tsType.kind) {
      diffs.push({
        kind: "kind-mismatch",
        type: typeName,
        rust: rustType.kind,
        ts: tsType.kind,
      });
      continue;
    }
    if (rustType.kind === "enum" && tsType.kind === "enum") {
      if (!deepEqual(rustType.values, tsType.values)) {
        diffs.push({
          kind: "enum-values",
          type: typeName,
          rust: rustType.values,
          ts: tsType.values,
        });
      }
      continue;
    }
    if (rustType.kind === "object" && tsType.kind === "object") {
      const rustFields = rustType.fields;
      const tsFields = tsType.fields;
      const fieldNames = new Set([...Object.keys(rustFields), ...Object.keys(tsFields)]);
      for (const fieldName of [...fieldNames].sort()) {
        const rustField = rustFields[fieldName];
        const tsField = tsFields[fieldName];
        if (!rustField) {
          diffs.push({ kind: "ts-extra-field", type: typeName, field: fieldName });
          continue;
        }
        if (!tsField) {
          diffs.push({ kind: "ts-missing-field", type: typeName, field: fieldName });
          continue;
        }
        if (!deepEqual(rustField.type, tsField.type)) {
          diffs.push({
            kind: "type-mismatch",
            type: typeName,
            field: fieldName,
            rust: rustField.type,
            ts: tsField.type,
          });
        }
        if (rustField.optional !== tsField.optional) {
          diffs.push({
            kind: "optional-mismatch",
            type: typeName,
            field: fieldName,
            rust: rustField.optional,
            ts: tsField.optional,
          });
        }
        if (rustField.nullable !== tsField.nullable) {
          diffs.push({
            kind: "nullable-mismatch",
            type: typeName,
            field: fieldName,
            rust: rustField.nullable,
            ts: tsField.nullable,
          });
        }
      }
    }
  }
  return diffs;
}

function allowKnownDiff(diff: Diff, used: Set<string>): boolean {
  switch (diff.kind) {
    case "ts-missing-field": {
      const key = `${diff.type}.${diff.field}`;
      if (RUST_ONLY_FIELDS.has(key)) {
        used.add(`rust-only:${key}`);
        return true;
      }
      return false;
    }
    case "ts-extra-field": {
      const key = `${diff.type}.${diff.field}`;
      if (TS_ONLY_FIELDS.has(key)) {
        used.add(`ts-only:${key}`);
        return true;
      }
      return false;
    }
    case "type-mismatch": {
      const key = `${diff.type}.${diff.field}`;
      if (
        TS_NARROW_ENUM_FOR_RUST_STRING.has(key) &&
        diff.rust === "string" &&
        isEnumShape(diff.ts)
      ) {
        used.add(`narrow-enum:${key}`);
        return true;
      }
      return false;
    }
    case "optional-mismatch": {
      const key = `${diff.type}.${diff.field}`;
      if (diff.rust === false && diff.ts === true) {
        if (TS_OPTIONAL_FOR_RUST_NULLABLE.has(key)) {
          used.add(`optional-nullable:${key}`);
          return true;
        }
        if (TS_OPTIONAL_FOR_RUST_REQUIRED.has(key)) {
          used.add(`optional-required:${key}`);
          return true;
        }
      }
      return false;
    }
    case "nullable-mismatch": {
      const key = `${diff.type}.${diff.field}`;
      if (diff.rust === true && diff.ts === false && TS_OPTIONAL_FOR_RUST_NULLABLE.has(key)) {
        used.add(`nullable-optional:${key}`);
        return true;
      }
      return false;
    }
    default:
      return false;
  }
}

describe("跨端类型形状契约（golden fixture）", () => {
  const extracted = extractTypeContract();

  it("pool.ts 的每个导出都已纳入契约或显式登记为前端独有", () => {
    const uncovered = extracted.exportedNames.filter(
      (name) => !fixture.types[name] && !FRONTEND_ONLY_TYPES[name]
    );
    expect(
      uncovered,
      "新增导出必须登记到 Rust COVERED_TYPES 或 FRONTEND_ONLY_TYPES，避免跨端类型静默漏检"
    ).toEqual([]);
  });

  it("前端类型形状与 Rust 生成的 golden 逐字段一致（已知存量差异除外）", () => {
    const diffs = collectDiffs(extracted.types);
    const used = new Set<string>();
    const unexpected = diffs.filter((diff) => !allowKnownDiff(diff, used));
    expect(
      unexpected.map((diff) => JSON.stringify(diff)),
      "发现未登记的跨端类型漂移：同步 Rust/TS 类型，或确认是有意差异后登记到白名单"
    ).toEqual([]);

    const stale: string[] = [];
    for (const key of TS_OPTIONAL_FOR_RUST_NULLABLE) {
      if (!used.has(`optional-nullable:${key}`) && !used.has(`nullable-optional:${key}`)) {
        stale.push(`TS_OPTIONAL_FOR_RUST_NULLABLE:${key}`);
      }
    }
    for (const key of TS_OPTIONAL_FOR_RUST_REQUIRED) {
      if (!used.has(`optional-required:${key}`)) {
        stale.push(`TS_OPTIONAL_FOR_RUST_REQUIRED:${key}`);
      }
    }
    for (const key of TS_NARROW_ENUM_FOR_RUST_STRING) {
      if (!used.has(`narrow-enum:${key}`)) {
        stale.push(`TS_NARROW_ENUM_FOR_RUST_STRING:${key}`);
      }
    }
    for (const key of RUST_ONLY_FIELDS) {
      if (!used.has(`rust-only:${key}`)) {
        stale.push(`RUST_ONLY_FIELDS:${key}`);
      }
    }
    for (const key of TS_ONLY_FIELDS) {
      if (!used.has(`ts-only:${key}`)) {
        stale.push(`TS_ONLY_FIELDS:${key}`);
      }
    }
    expect(stale, "白名单存在已失效条目，请删除").toEqual([]);
  });
});
