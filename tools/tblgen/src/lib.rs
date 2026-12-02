//! Build-time LLVM TableGen backend for dendro.
//!
//! This crate is deliberately not a dependency of dendro-ir: it links nothing
//! at runtime and only consumes the JSON emitted by llvm-tblgen -dump-json.
//! Generated Rust is committed, so normal builds do not need LLVM.
//!
//! The input is a real TableGen file (classes, inheritance, let, dag,
//! anonymous records) using the ODS-like base classes in tools/tblgen/base.td.

use std::fmt::Write as _;

use serde_json::{Map, Value};

/// Version of the generated Rust schema.  Bump when the emitted shape changes.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Constraint {
    Type(String),
    Variadic(Box<Constraint>),
    Optional(Box<Constraint>),
    AnyOf(Vec<Constraint>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrKind {
    Atom(String),
    List(Box<AttrKind>),
    Optional(Box<AttrKind>),
    Default(Box<AttrKind>, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: String,
    pub constraint: Constraint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    pub name: String,
    pub kind: AttrKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpDef {
    /// Fully-qualified op name, e.g. dendro.filter.
    pub name: String,
    pub dialect: String,
    /// The TableGen opName (without the dialect prefix).
    pub mnemonic: String,
    pub traits: Vec<String>,
    pub operands: Vec<Port>,
    pub results: Vec<Port>,
    pub attrs: Vec<Attr>,
    pub regions: Vec<Region>,
    pub successors: Vec<Region>,
    pub assembly_format: String,
    pub portability: String,
    pub has_verifier: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub ops: Vec<OpDef>,
    pub source_hash: u64,
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

pub fn parse_schema(json: &str) -> Result<Schema, String> {
    let root: Value = serde_json::from_str(json).map_err(|err| format!("invalid JSON: {err}"))?;
    let root = root
        .as_object()
        .ok_or_else(|| "TableGen JSON root is not an object".to_string())?;

    let op_names = root
        .get("!instanceof")
        .and_then(|value| value.get("Op"))
        .and_then(Value::as_array)
        .ok_or_else(|| "missing !instanceof.Op".to_string())?;

    let mut ops = Vec::with_capacity(op_names.len());
    for name in op_names {
        let name = name
            .as_str()
            .ok_or_else(|| "!instanceof.Op contains a non-string".to_string())?;
        let record = record(root, name)?;
        ops.push(parse_op(root, name, record)?);
    }
    ops.sort_by(|left, right| left.name.cmp(&right.name));

    Ok(Schema {
        ops,
        source_hash: fnv1a(json.as_bytes()),
    })
}

fn parse_op(
    root: &Map<String, Value>,
    record_name: &str,
    op: &Map<String, Value>,
) -> Result<OpDef, String> {
    let dialect = {
        let def = op
            .get("dialect")
            .and_then(def_name)
            .ok_or_else(|| format!("op '{record_name}' has no dialect def"))?;
        let dialect_record = record(root, def)?;
        string_field(dialect_record, "dialectName")?
    };
    let mnemonic = string_field(op, "opName")?;
    let name = format!("{dialect}.{mnemonic}");

    let mut operands = Vec::new();
    let mut attrs = Vec::new();
    for (arg_name, def) in dag_args(op, "arguments")? {
        let arg_record = record(root, &def)?;
        if is_subclass(arg_record, "Attr") {
            attrs.push(Attr {
                name: arg_name,
                kind: resolve_attr(root, &def)?,
            });
        } else if is_subclass(arg_record, "Type") {
            operands.push(Port {
                name: arg_name,
                constraint: resolve_constraint(root, &def)?,
            });
        } else {
            return Err(format!(
                "op '{name}' argument '{arg_name}': '{def}' is neither a Type nor an Attr"
            ));
        }
    }

    let mut results = Vec::new();
    for (arg_name, def) in dag_args(op, "results")? {
        results.push(Port {
            name: arg_name,
            constraint: resolve_constraint(root, &def)?,
        });
    }

    let regions = dag_args(op, "regions")?
        .into_iter()
        .map(|(name, kind)| Region { name, kind })
        .collect();
    let successors = dag_args(op, "successors")?
        .into_iter()
        .map(|(name, kind)| Region { name, kind })
        .collect();

    let traits = parse_traits(root, op)?;

    Ok(OpDef {
        name,
        dialect,
        mnemonic,
        traits,
        operands,
        results,
        attrs,
        regions,
        successors,
        assembly_format: op
            .get("assemblyFormat")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        portability: op
            .get("portability")
            .and_then(Value::as_str)
            .unwrap_or("portable")
            .to_string(),
        has_verifier: op.get("hasVerifier").and_then(Value::as_i64).unwrap_or(0) != 0,
    })
}

fn parse_traits(root: &Map<String, Value>, op: &Map<String, Value>) -> Result<Vec<String>, String> {
    let Some(traits) = op.get("opTraits").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(traits.len());
    for trait_ in traits {
        let def =
            def_name(trait_).ok_or_else(|| format!("opTraits element is not a def: {trait_}"))?;
        let trait_record = record(root, def)?;
        out.push(
            trait_record
                .get("traitName")
                .and_then(Value::as_str)
                .unwrap_or(def)
                .to_string(),
        );
    }
    Ok(out)
}

fn resolve_constraint(root: &Map<String, Value>, def: &str) -> Result<Constraint, String> {
    let record = record(root, def)?;
    if is_subclass(record, "Variadic") {
        let elem = record
            .get("elem")
            .and_then(def_name)
            .ok_or_else(|| format!("variadic '{def}' has no elem"))?;
        return Ok(Constraint::Variadic(Box::new(resolve_constraint(
            root, elem,
        )?)));
    }
    if is_subclass(record, "Optional") {
        let elem = record
            .get("elem")
            .and_then(def_name)
            .ok_or_else(|| format!("optional '{def}' has no elem"))?;
        return Ok(Constraint::Optional(Box::new(resolve_constraint(
            root, elem,
        )?)));
    }
    if is_subclass(record, "AnyOf") {
        let alts = record
            .get("alts")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("anyof '{def}' has no alts list"))?;
        let mut constraints = Vec::with_capacity(alts.len());
        for alt in alts {
            let alt =
                def_name(alt).ok_or_else(|| format!("anyof '{def}' has a non-def alternative"))?;
            constraints.push(resolve_constraint(root, alt)?);
        }
        return Ok(Constraint::AnyOf(constraints));
    }
    if is_subclass(record, "Type") {
        return Ok(Constraint::Type(string_field(record, "typeName")?));
    }
    Err(format!("'{def}' is not a Type constraint"))
}

fn resolve_attr(root: &Map<String, Value>, def: &str) -> Result<AttrKind, String> {
    let record = record(root, def)?;
    if is_subclass(record, "DefaultValuedAttr") {
        let elem = record
            .get("elem")
            .and_then(def_name)
            .ok_or_else(|| format!("default attr '{def}' has no elem"))?;
        let default = string_field(record, "defaultValue")?;
        return Ok(AttrKind::Default(
            Box::new(resolve_attr(root, elem)?),
            default,
        ));
    }
    if is_subclass(record, "OptionalAttr") {
        let elem = record
            .get("elem")
            .and_then(def_name)
            .ok_or_else(|| format!("optional attr '{def}' has no elem"))?;
        return Ok(AttrKind::Optional(Box::new(resolve_attr(root, elem)?)));
    }
    if is_subclass(record, "ListAttr") {
        let elem = record
            .get("elem")
            .and_then(def_name)
            .ok_or_else(|| format!("list attr '{def}' has no elem"))?;
        return Ok(AttrKind::List(Box::new(resolve_attr(root, elem)?)));
    }
    if is_subclass(record, "Attr") {
        return Ok(AttrKind::Atom(string_field(record, "attrName")?));
    }
    Err(format!("'{def}' is not an Attr constraint"))
}

fn record<'a>(root: &'a Map<String, Value>, name: &str) -> Result<&'a Map<String, Value>, String> {
    root.get(name)
        .ok_or_else(|| format!("record '{name}' not found in TableGen JSON"))?
        .as_object()
        .ok_or_else(|| format!("record '{name}' is not an object"))
}

fn string_field(record: &Map<String, Value>, field: &str) -> Result<String, String> {
    record
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            format!(
                "record '{}' has no string field '{field}'",
                record_name(record)
            )
        })
}

fn record_name(record: &Map<String, Value>) -> &str {
    record
        .get("!name")
        .and_then(Value::as_str)
        .unwrap_or("<anonymous>")
}

fn def_name(value: &Value) -> Option<&str> {
    value.get("def").and_then(Value::as_str)
}

fn superclasses(record: &Map<String, Value>) -> Vec<&str> {
    record
        .get("!superclasses")
        .and_then(Value::as_array)
        .map(|values| values.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn is_subclass(record: &Map<String, Value>, class: &str) -> bool {
    superclasses(record).contains(&class)
}

fn dag_args(record: &Map<String, Value>, field: &str) -> Result<Vec<(String, String)>, String> {
    let Some(dag) = record.get(field) else {
        return Ok(Vec::new());
    };
    let args = dag
        .get("args")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("'{field}' is not a dag"))?;
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        let pair = arg
            .as_array()
            .ok_or_else(|| format!("'{field}' dag argument is not a pair"))?;
        let value = pair
            .first()
            .ok_or_else(|| format!("'{field}' dag argument has no value"))?;
        let def = def_name(value)
            .ok_or_else(|| format!("'{field}' dag argument is not a def: {value}"))?;
        let name = pair
            .get(1)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        out.push((name, def.to_string()));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

pub fn render(schema: &Schema, source_label: &str) -> String {
    let mut out = String::new();
    writeln!(
        out,
        "// @generated by dendro-tblgen (schema v{SCHEMA_VERSION}) from {source_label}; do not edit."
    )
    .expect("writing to String cannot fail");
    writeln!(out, "// source_hash: 0x{:016x}", schema.source_hash)
        .expect("writing to String cannot fail");
    writeln!(out).expect("writing to String cannot fail");
    out.push_str(PRELUDE);
    out.push_str("pub static OPS: &[OpDef] = &[\n");
    for op in &schema.ops {
        render_op(&mut out, op);
    }
    out.push_str("];\n");
    out
}

fn render_op(out: &mut String, op: &OpDef) {
    writeln!(out, "    OpDef {{").expect("writing to String cannot fail");
    writeln!(out, "        name: {:?},", op.name).expect("writing to String cannot fail");
    writeln!(out, "        dialect: {:?},", op.dialect).expect("writing to String cannot fail");
    writeln!(out, "        mnemonic: {:?},", op.mnemonic).expect("writing to String cannot fail");
    render_str_slice(out, "traits", &op.traits);
    render_ports(out, "operands", &op.operands);
    render_ports(out, "results", &op.results);
    render_attrs(out, &op.attrs);
    render_regions(out, "regions", &op.regions);
    render_regions(out, "successors", &op.successors);
    writeln!(out, "        assembly_format: {:?},", op.assembly_format)
        .expect("writing to String cannot fail");
    writeln!(out, "        portability: {:?},", op.portability)
        .expect("writing to String cannot fail");
    writeln!(out, "        has_verifier: {},", op.has_verifier)
        .expect("writing to String cannot fail");
    writeln!(out, "    }},").expect("writing to String cannot fail");
}

fn render_str_slice(out: &mut String, field: &str, values: &[String]) {
    if values.is_empty() {
        writeln!(out, "        {field}: &[],").expect("writing to String cannot fail");
        return;
    }
    let rendered = values
        .iter()
        .map(|value| format!("{value:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(out, "        {field}: &[{rendered}],").expect("writing to String cannot fail");
}

fn render_ports(out: &mut String, field: &str, ports: &[Port]) {
    if ports.is_empty() {
        writeln!(out, "        {field}: &[],").expect("writing to String cannot fail");
        return;
    }
    writeln!(out, "        {field}: &[").expect("writing to String cannot fail");
    for port in ports {
        writeln!(
            out,
            "            Port {{ name: {:?}, constraint: {} }},",
            port.name,
            render_constraint(&port.constraint)
        )
        .expect("writing to String cannot fail");
    }
    writeln!(out, "        ],").expect("writing to String cannot fail");
}

fn render_attrs(out: &mut String, attrs: &[Attr]) {
    if attrs.is_empty() {
        writeln!(out, "        attrs: &[],").expect("writing to String cannot fail");
        return;
    }
    writeln!(out, "        attrs: &[").expect("writing to String cannot fail");
    for attr in attrs {
        writeln!(
            out,
            "            Attr {{ name: {:?}, kind: {} }},",
            attr.name,
            render_attr_kind(&attr.kind)
        )
        .expect("writing to String cannot fail");
    }
    writeln!(out, "        ],").expect("writing to String cannot fail");
}

fn render_regions(out: &mut String, field: &str, regions: &[Region]) {
    if regions.is_empty() {
        writeln!(out, "        {field}: &[],").expect("writing to String cannot fail");
        return;
    }
    writeln!(out, "        {field}: &[").expect("writing to String cannot fail");
    for region in regions {
        writeln!(
            out,
            "            Region {{ name: {:?}, kind: {:?} }},",
            region.name, region.kind
        )
        .expect("writing to String cannot fail");
    }
    writeln!(out, "        ],").expect("writing to String cannot fail");
}

fn render_constraint(constraint: &Constraint) -> String {
    match constraint {
        Constraint::Type(name) => format!("Constraint::Type({name:?})"),
        Constraint::Variadic(inner) => {
            format!("Constraint::Variadic(&{})", render_constraint(inner))
        }
        Constraint::Optional(inner) => {
            format!("Constraint::Optional(&{})", render_constraint(inner))
        }
        Constraint::AnyOf(alts) => {
            let alts = alts
                .iter()
                .map(render_constraint)
                .collect::<Vec<_>>()
                .join(", ");
            format!("Constraint::AnyOf(&[{alts}])")
        }
    }
}

fn render_attr_kind(kind: &AttrKind) -> String {
    match kind {
        AttrKind::Atom(name) => format!("AttrKind::Atom({name:?})"),
        AttrKind::List(inner) => format!("AttrKind::List(&{})", render_attr_kind(inner)),
        AttrKind::Optional(inner) => format!("AttrKind::Optional(&{})", render_attr_kind(inner)),
        AttrKind::Default(inner, value) => {
            format!("AttrKind::Default(&{}, {value:?})", render_attr_kind(inner))
        }
    }
}

// ---------------------------------------------------------------------------
// dendro-ir backend
// ---------------------------------------------------------------------------

/// Emit a module compatible with dendro_ir::ops::OpInfo.
pub fn render_dendro_ir(schema: &Schema, source_label: &str) -> Result<String, String> {
    let mut out = String::new();
    writeln!(
        out,
        "// @generated by dendro-tblgen (dendro-ir backend, schema v{SCHEMA_VERSION}) from {source_label}; do not edit."
    )
    .expect("writing to String cannot fail");
    writeln!(out, "// source_hash: 0x{:016x}", schema.source_hash)
        .expect("writing to String cannot fail");
    writeln!(out).expect("writing to String cannot fail");
    out.push_str(
        "use crate::ops::{\n    AttrInfo, AttrKind, Constraint, OpInfo, Port, Portability, RegionInfo, Trait,\n};\n\n",
    );
    out.push_str("#[rustfmt::skip]\npub static OPS: &[OpInfo] = &[\n");
    for op in &schema.ops {
        render_ir_op(&mut out, op)?;
    }
    out.push_str("];\n");
    Ok(out)
}

fn render_ir_op(out: &mut String, op: &OpDef) -> Result<(), String> {
    writeln!(out, "    OpInfo {{").expect("writing to String cannot fail");
    writeln!(out, "        name: {:?},", op.name).expect("writing to String cannot fail");
    render_ir_ports(out, "operands", &op.operands)?;
    render_ir_ports(out, "results", &op.results)?;
    render_ir_attrs(out, &op.attrs);
    render_ir_regions(out, "regions", &op.regions);
    render_ir_regions(out, "successors", &op.successors);
    render_ir_traits(out, &op.traits)?;
    writeln!(
        out,
        "        portability: {},",
        render_ir_portability(&op.portability)?
    )
    .expect("writing to String cannot fail");
    writeln!(out, "        assembly_format: {:?},", op.assembly_format)
        .expect("writing to String cannot fail");
    writeln!(out, "    }},").expect("writing to String cannot fail");
    Ok(())
}

fn render_ir_ports(out: &mut String, field: &str, ports: &[Port]) -> Result<(), String> {
    if ports.is_empty() {
        writeln!(out, "        {field}: &[],").expect("writing to String cannot fail");
        return Ok(());
    }
    writeln!(out, "        {field}: &[").expect("writing to String cannot fail");
    for port in ports {
        let (constraint, variadic, optional) = flatten_constraint(&port.constraint);
        writeln!(
            out,
            "            Port {{ name: {:?}, constraint: {}, variadic: {}, optional: {} }},",
            port.name,
            render_ir_constraint(constraint)?,
            variadic,
            optional
        )
        .expect("writing to String cannot fail");
    }
    writeln!(out, "        ],").expect("writing to String cannot fail");
    Ok(())
}

fn render_ir_attrs(out: &mut String, attrs: &[Attr]) {
    if attrs.is_empty() {
        writeln!(out, "        attrs: &[],").expect("writing to String cannot fail");
        return;
    }
    writeln!(out, "        attrs: &[").expect("writing to String cannot fail");
    for attr in attrs {
        writeln!(
            out,
            "            AttrInfo {{ name: {:?}, kind: {} }},",
            attr.name,
            render_ir_attr_kind(&attr.kind)
        )
        .expect("writing to String cannot fail");
    }
    writeln!(out, "        ],").expect("writing to String cannot fail");
}

fn render_ir_regions(out: &mut String, field: &str, regions: &[Region]) {
    if regions.is_empty() {
        writeln!(out, "        {field}: &[],").expect("writing to String cannot fail");
        return;
    }
    writeln!(out, "        {field}: &[").expect("writing to String cannot fail");
    for region in regions {
        writeln!(
            out,
            "            RegionInfo {{ name: {:?}, kind: {:?} }},",
            region.name, region.kind
        )
        .expect("writing to String cannot fail");
    }
    writeln!(out, "        ],").expect("writing to String cannot fail");
}

fn render_ir_traits(out: &mut String, traits: &[String]) -> Result<(), String> {
    if traits.is_empty() {
        writeln!(out, "        traits: &[],").expect("writing to String cannot fail");
        return Ok(());
    }
    let mut rendered = Vec::with_capacity(traits.len());
    for trait_ in traits {
        rendered.push(render_ir_trait(trait_)?);
    }
    writeln!(out, "        traits: &[{}],", rendered.join(", "))
        .expect("writing to String cannot fail");
    Ok(())
}

fn render_ir_trait(name: &str) -> Result<&'static str, String> {
    match name {
        "Pure" => Ok("Trait::Pure"),
        "Effectful" => Ok("Trait::Effectful"),
        "Terminator" => Ok("Trait::Terminator"),
        "Region" => Ok("Trait::Region"),
        "Symbol" => Ok("Trait::Symbol"),
        "Hint" => Ok("Trait::Hint"),
        "Droppable" => Ok("Trait::Droppable"),
        other => Err(format!("unknown trait '{other}'")),
    }
}

fn render_ir_portability(value: &str) -> Result<String, String> {
    if let Some(dialect) = value.strip_prefix("dialect:") {
        return Ok(format!("Portability::Dialect({dialect:?})"));
    }
    match value {
        "standard" => Ok("Portability::Standard".to_string()),
        "portable" => Ok("Portability::Portable".to_string()),
        "internal" => Ok("Portability::Internal".to_string()),
        other => Err(format!("unknown portability '{other}'")),
    }
}

fn render_ir_constraint(constraint: &Constraint) -> Result<String, String> {
    match constraint {
        Constraint::Type(name) => match name.as_str() {
            "rel" => Ok("Constraint::Rel".to_string()),
            "scalar" => Ok("Constraint::Scalar".to_string()),
            "bool" => Ok("Constraint::Bool".to_string()),
            "table" => Ok("Constraint::Table".to_string()),
            "token" => Ok("Constraint::Token".to_string()),
            "any" => Ok("Constraint::Any".to_string()),
            "plan" => Ok("Constraint::Plan".to_string()),
            "expr" => Ok("Constraint::Expr".to_string()),
            other => Err(format!("unknown type constraint '{other}'")),
        },
        Constraint::AnyOf(alts) => {
            let mut rendered = Vec::with_capacity(alts.len());
            for alt in alts {
                let (inner, variadic, optional) = flatten_constraint(alt);
                if variadic || optional {
                    return Err("AnyOf alternatives must be plain types".to_string());
                }
                rendered.push(render_ir_constraint(inner)?);
            }
            Ok(format!("Constraint::AnyOf(&[{}])", rendered.join(", ")))
        }
        Constraint::Variadic(_) | Constraint::Optional(_) => {
            Err("nested Variadic/Optional is not supported by OpInfo::Port".to_string())
        }
    }
}

fn flatten_constraint(constraint: &Constraint) -> (&Constraint, bool, bool) {
    match constraint {
        Constraint::Variadic(inner) => {
            let (base, _, optional) = flatten_constraint(inner);
            (base, true, optional)
        }
        Constraint::Optional(inner) => {
            let (base, variadic, _) = flatten_constraint(inner);
            (base, variadic, true)
        }
        other => (other, false, false),
    }
}

fn render_ir_attr_kind(kind: &AttrKind) -> String {
    match kind {
        AttrKind::Atom(name) => format!("AttrKind::Atom({name:?})"),
        AttrKind::List(inner) => format!("AttrKind::List(&{})", render_ir_attr_kind(inner)),
        AttrKind::Optional(inner) => {
            format!("AttrKind::Optional(&{})", render_ir_attr_kind(inner))
        }
        AttrKind::Default(inner, value) => {
            format!(
                "AttrKind::Default(&{}, {value:?})",
                render_ir_attr_kind(inner)
            )
        }
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

const PRELUDE: &str = r#"#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Constraint {
    Type(&'static str),
    Variadic(&'static Constraint),
    Optional(&'static Constraint),
    AnyOf(&'static [Constraint]),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrKind {
    Atom(&'static str),
    List(&'static AttrKind),
    Optional(&'static AttrKind),
    Default(&'static AttrKind, &'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: &'static str,
    pub constraint: Constraint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    pub name: &'static str,
    pub kind: AttrKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: &'static str,
    pub kind: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpDef {
    pub name: &'static str,
    pub dialect: &'static str,
    pub mnemonic: &'static str,
    pub traits: &'static [&'static str],
    pub operands: &'static [Port],
    pub results: &'static [Port],
    pub attrs: &'static [Attr],
    pub regions: &'static [Region],
    pub successors: &'static [Region],
    pub assembly_format: &'static str,
    pub portability: &'static str,
    pub has_verifier: bool,
}

"#;
