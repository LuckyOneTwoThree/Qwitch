//! 跨端类型形状契约（golden）。
//!
//! 前端 `src/types/pool.ts` 是 Rust `src-tauri/src/domain/pools.rs` 的手写镜像。
//! 这里直接从 Rust 源码解析 `struct` / `enum` 与 `serde` 属性，生成类型形状
//! golden fixture；前端 `src/types/poolTypes.golden.test.ts` 用 TypeScript AST
//! 解析 `pool.ts` 并与同一份 fixture 比对。任一端新增/删除/改名字段、改类型或
//! 改可选性都会让对应测试失败。
//!
//! 有意变更 Rust 类型后：
//!   PHASE0_UPDATE_GOLDEN=1 cargo test --test type_contract
//! 然后人工 diff `src/data/__fixtures__/poolTypes.golden.json`，再同步前端类型。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde_json::{json, Value};
use syn::{Attribute, Fields, GenericArgument, Item, PathArguments, Type};

/// 参与跨端形状契约的类型。新增跨端类型时在这里登记，并同步前端测试。
const COVERED_TYPES: &[&str] = &[
    // 枚举
    "PoolStrategy",
    "AffinityMode",
    "UpstreamChannel",
    "AgentBindingStatus",
    "WireProtocolKind",
    "CodeArtsAuthMode",
    "MemberTier",
    // 对象
    "PoolModelPolicy",
    "PoolMember",
    "AccountPool",
    "AgentBindingOptions",
    "AgentBinding",
    "AgentExposedModel",
    "RoutingAttempt",
    "RoutingTraceItem",
    "GatewayRuntimeState",
    "ContextWindowTier",
    "UpstreamModelOption",
    "UpstreamAccountCandidate",
    "RunPoolSimulationInput",
    "RunPoolSimulationResult",
];

/// 仅在前端内联联合类型中出现的 Rust 枚举：参与字段类型内联，但不单独生成
/// 类型条目（前端没有同名导出）。
const INLINE_ENUM_TYPES: &[&str] = &[
    "RoutingAttemptOutcome",
    "RoutingTraceStatus",
    "UsageSource",
    "SimulationFailureMode",
];

#[derive(Default)]
struct SerdeAttrs {
    rename: Option<String>,
    rename_all: Option<String>,
    skip_serializing: bool,
    skip_serializing_if: Option<String>,
}

fn serde_attrs(attrs: &[Attribute]) -> Result<SerdeAttrs, String> {
    let mut out = SerdeAttrs::default();
    for attr in attrs {
        if !attr.path().is_ident("serde") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") {
                let lit: syn::LitStr = meta.value()?.parse()?;
                out.rename = Some(lit.value());
            } else if meta.path.is_ident("rename_all") {
                let lit: syn::LitStr = meta.value()?.parse()?;
                out.rename_all = Some(lit.value());
            } else if meta.path.is_ident("skip_serializing") || meta.path.is_ident("skip") {
                out.skip_serializing = true;
            } else if meta.path.is_ident("skip_serializing_if") {
                let lit: syn::LitStr = meta.value()?.parse()?;
                out.skip_serializing_if = Some(lit.value());
            } else if meta.path.is_ident("default") {
                if meta.input.peek(syn::Token![=]) {
                    let _: syn::Expr = meta.value()?.parse()?;
                }
            } else if meta.path.is_ident("transparent")
                || meta.path.is_ident("deny_unknown_fields")
                || meta.path.is_ident("skip_deserializing")
            {
                // 不影响序列化形状。
            } else if meta.path.is_ident("alias") {
                let _: syn::LitStr = meta.value()?.parse()?;
            } else {
                return Err(meta.error("unsupported serde attribute in type contract"));
            }
            Ok(())
        })
        .map_err(|e| format!("解析 serde 属性失败: {e}"))?;
    }
    Ok(out)
}

fn snake_to_camel(name: &str) -> String {
    let mut out = String::new();
    for (idx, part) in name.split('_').enumerate() {
        if idx == 0 {
            out.push_str(part);
        } else {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                out.extend(first.to_uppercase());
                out.push_str(chars.as_str());
            }
        }
    }
    out
}

fn pascal_to_snake(name: &str) -> String {
    let mut out = String::new();
    let mut prev_upper = false;
    for (idx, ch) in name.chars().enumerate() {
        if ch.is_uppercase() {
            if idx > 0 && !prev_upper {
                out.push('_');
            }
            out.extend(ch.to_lowercase());
            prev_upper = true;
        } else {
            out.push(ch);
            prev_upper = false;
        }
    }
    out
}

fn apply_rename_all(name: &str, rule: Option<&str>, is_variant: bool) -> Result<String, String> {
    match rule {
        None => Ok(name.to_string()),
        Some("camelCase") => Ok(snake_to_camel(name)),
        Some("snake_case") => {
            if is_variant {
                Ok(pascal_to_snake(name))
            } else {
                Ok(name.to_string())
            }
        }
        Some("SCREAMING_SNAKE_CASE") => Ok(pascal_to_snake(name).to_ascii_uppercase()),
        Some("lowercase") => Ok(name.to_ascii_lowercase()),
        Some("UPPERCASE") => Ok(name.to_ascii_uppercase()),
        Some(other) => Err(format!("unsupported rename_all rule `{other}`")),
    }
}

fn generic_types(seg: &syn::PathSegment) -> Result<Vec<&Type>, String> {
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return Err(format!("`{}` 缺少泛型参数", seg.ident));
    };
    Ok(args
        .args
        .iter()
        .filter_map(|arg| match arg {
            GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })
        .collect())
}

fn first_generic_type(seg: &syn::PathSegment) -> Result<&Type, String> {
    generic_types(seg)?
        .into_iter()
        .next()
        .ok_or_else(|| format!("`{}` 缺少类型参数", seg.ident))
}

fn parse_type(
    ty: &Type,
    enums: &BTreeMap<String, Vec<String>>,
    structs: &BTreeSet<String>,
) -> Result<Value, String> {
    match ty {
        Type::Path(tp) => {
            if tp.qself.is_some() {
                return Err("不支持 qualified self 类型".into());
            }
            let seg = tp
                .path
                .segments
                .last()
                .ok_or_else(|| "空类型路径".to_string())?;
            let ident = seg.ident.to_string();
            match ident.as_str() {
                "Option" => parse_type(first_generic_type(seg)?, enums, structs),
                "Vec" => {
                    Ok(json!({ "array": parse_type(first_generic_type(seg)?, enums, structs)? }))
                }
                "BTreeMap" | "HashMap" => {
                    let args = generic_types(seg)?;
                    if args.len() != 2 {
                        return Err(format!("`{ident}` 需要两个泛型参数"));
                    }
                    Ok(json!({ "record": parse_type(args[1], enums, structs)? }))
                }
                "String" | "str" => Ok(json!("string")),
                "bool" => Ok(json!("boolean")),
                "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize"
                | "f32" | "f64" => Ok(json!("number")),
                // 前端 `TargetAgentId` 是开放字符串；Rust 侧 `AgentId` 是开放边界类型，
                // `TargetAgentId` 是内置封闭枚举，两者在线格式上都是 snake_case 字符串，
                // 统一按 agent_id 比对。
                "AgentId" | "TargetAgentId" => Ok(json!("agent_id")),
                _ => {
                    if let Some(values) = enums.get(&ident) {
                        Ok(json!({ "enum": values }))
                    } else if structs.contains(&ident) {
                        Ok(json!({ "ref": ident }))
                    } else {
                        Err(format!("未登记的类型 `{ident}`"))
                    }
                }
            }
        }
        Type::Reference(reference) => parse_type(&reference.elem, enums, structs),
        Type::Array(array) => Ok(json!({ "array": parse_type(&array.elem, enums, structs)? })),
        Type::Slice(slice) => Ok(json!({ "array": parse_type(&slice.elem, enums, structs)? })),
        _ => Err("不支持的类型语法".into()),
    }
}

fn field_shape(
    ty: &Type,
    attrs: &SerdeAttrs,
    enums: &BTreeMap<String, Vec<String>>,
    structs: &BTreeSet<String>,
) -> Result<Value, String> {
    let (inner_ty, is_option, is_vec) = match ty {
        Type::Path(tp) => {
            let ident = tp.path.segments.last().map(|s| s.ident.to_string());
            match ident.as_deref() {
                Some("Option") => {
                    let seg = tp.path.segments.last().expect("checked");
                    (first_generic_type(seg)?, true, false)
                }
                Some("Vec") => (ty, false, true),
                _ => (ty, false, false),
            }
        }
        _ => (ty, false, false),
    };

    let mut optional = false;
    let mut nullable = false;
    if is_option {
        if attrs.skip_serializing_if.is_some() {
            optional = true;
        } else {
            nullable = true;
        }
    } else if is_vec && attrs.skip_serializing_if.is_some() {
        optional = true;
    }

    Ok(json!({
        "type": parse_type(inner_ty, enums, structs)?,
        "optional": optional,
        "nullable": nullable,
    }))
}

fn build_type_contract() -> Result<Value, String> {
    let source_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/domain/pools.rs");
    let source = fs::read_to_string(&source_path)
        .map_err(|e| format!("读取 {} 失败: {e}", source_path.display()))?;
    let file = syn::parse_file(&source).map_err(|e| format!("解析 pools.rs 失败: {e}"))?;

    let covered: BTreeSet<&str> = COVERED_TYPES.iter().copied().collect();
    let enum_names: BTreeSet<&str> = COVERED_TYPES
        .iter()
        .chain(INLINE_ENUM_TYPES.iter())
        .copied()
        .collect();
    let structs: BTreeSet<String> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(s) if covered.contains(s.ident.to_string().as_str()) => {
                Some(s.ident.to_string())
            }
            _ => None,
        })
        .collect();

    let mut enums: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in &file.items {
        let Item::Enum(e) = item else { continue };
        let name = e.ident.to_string();
        if !enum_names.contains(name.as_str()) {
            continue;
        }
        let container = serde_attrs(&e.attrs)?;
        let mut values = Vec::new();
        for variant in &e.variants {
            let attrs = serde_attrs(&variant.attrs)?;
            if attrs.skip_serializing {
                continue;
            }
            if !matches!(variant.fields, Fields::Unit) {
                return Err(format!("枚举 {name}::{} 不是 unit variant", variant.ident));
            }
            let raw = variant.ident.to_string();
            let wire = match attrs.rename.as_deref() {
                Some(rename) => rename.to_string(),
                None => apply_rename_all(&raw, container.rename_all.as_deref(), true)?,
            };
            values.push(wire);
        }
        values.sort();
        values.dedup();
        enums.insert(name, values);
    }

    let mut types = BTreeMap::new();
    for item in &file.items {
        let Item::Struct(s) = item else { continue };
        let name = s.ident.to_string();
        if !covered.contains(name.as_str()) {
            continue;
        }
        let container = serde_attrs(&s.attrs)?;
        let Fields::Named(named) = &s.fields else {
            return Err(format!("结构体 {name} 不是具名字段"));
        };
        let mut fields = BTreeMap::new();
        for field in &named.named {
            let attrs = serde_attrs(&field.attrs)?;
            if attrs.skip_serializing {
                continue;
            }
            let ident = field
                .ident
                .as_ref()
                .ok_or_else(|| format!("结构体 {name} 存在匿名字段"))?
                .to_string();
            let wire = match attrs.rename.as_deref() {
                Some(rename) => rename.to_string(),
                None => apply_rename_all(&ident, container.rename_all.as_deref(), false)?,
            };
            let shape = field_shape(&field.ty, &attrs, &enums, &structs)?;
            if fields.insert(wire.clone(), shape).is_some() {
                return Err(format!("结构体 {name} 的字段 `{wire}` 重名"));
            }
        }
        types.insert(name, json!({ "kind": "object", "fields": fields }));
    }

    for (name, values) in &enums {
        if covered.contains(name.as_str()) {
            types.insert(name.clone(), json!({ "kind": "enum", "values": values }));
        }
    }

    let missing: Vec<_> = COVERED_TYPES
        .iter()
        .filter(|name| !types.contains_key(**name))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "COVERED_TYPES 中以下类型在 pools.rs 里找不到: {}",
            missing.join(", ")
        ));
    }

    Ok(json!({
        "note": "跨端类型形状契约：由 Rust 源码 `src-tauri/src/domain/pools.rs` 生成，前端 `src/types/poolTypes.golden.test.ts` 用 TypeScript AST 解析 `src/types/pool.ts` 并逐字段比对。改 Rust 类型后用 PHASE0_UPDATE_GOLDEN=1 cargo test --test type_contract 重新生成并人工 diff。",
        "types": types,
    }))
}

#[test]
fn pool_types_golden_fixture_is_up_to_date() {
    let fixture = build_type_contract().expect("生成跨端类型形状契约");
    let json = serde_json::to_string_pretty(&fixture).expect("序列化类型形状契约");
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("src/data/__fixtures__/poolTypes.golden.json");

    if std::env::var("PHASE0_UPDATE_GOLDEN").as_deref() == Ok("1") {
        fs::create_dir_all(path.parent().expect("fixture dir")).expect("mkdir");
        fs::write(&path, format!("{json}\n")).expect("write golden fixture");
        return;
    }

    let committed = fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "读取类型形状 golden 失败（{e}）：{}；确认实现后用 PHASE0_UPDATE_GOLDEN=1 cargo test --test type_contract 生成",
            path.display()
        )
    });
    assert_eq!(
        committed.trim_end(),
        json,
        "类型形状 golden 与当前 Rust 类型不一致：确认每一处变化都是预期的，再用 PHASE0_UPDATE_GOLDEN=1 cargo test --test type_contract 重新生成并人工 diff"
    );
}
