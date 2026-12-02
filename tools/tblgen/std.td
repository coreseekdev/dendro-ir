// Dendro std dialect: first semantic SQL IR draft.
//
// This file is a design prototype for the target IR, not the legacy
// !plan/!expr registry.  Every relation value is !rel<...>; every scalar is
// !scalar<SqlType> (the Rust side maps this to Type::Scalar); predicates are
// !bool.  Attributes are structured (see AggSpec/WindowSpec), not dotted keys.

include "base.td"

def Std : Dialect<"std">;

class Std_Op<string mnemonic, list<Trait> traits = []>
    : Op<Std, mnemonic, traits> {
  let portability = "standard";
}

class Std_RelOp<string mnemonic, list<Trait> traits = []>
    : Std_Op<mnemonic, [Pure] # traits> {
  let results = (outs Rel:$result);
}

// ---------------------------------------------------------------------------
// Structured attributes
// ---------------------------------------------------------------------------

def AggSpec : Attr<"agg_spec"> {
  string summary = "one aggregate call: func, distinct, is_star, arg_index";
}

def WindowSpec : Attr<"window_spec"> {
  string summary = "one window call: func, partition_len, order_len, frame";
}

// ---------------------------------------------------------------------------
// Relational core
// ---------------------------------------------------------------------------

def TableSymbol : Std_Op<"table", [Pure, Symbol]> {
  let arguments = (ins StrAttr:$name);
  let results = (outs Table:$result);
}

def Values : Std_RelOp<"values"> {
  let arguments = (ins ListAttr<StrAttr>:$rows);
  let assemblyFormat = "attr-dict `:` type($result)";
}

def Scan : Std_RelOp<"scan"> {
  let arguments = (ins Table:$table, StrAttr:$as_of);
  let assemblyFormat = "$table attr-dict `:` type($result)";
}

def Field : Std_Op<"field", [Pure]> {
  let arguments = (ins Rel:$input, I64Attr:$index, StrAttr:$name);
  let results = (outs Scalar:$result);
  let assemblyFormat = "$input `,` $index attr-dict `:` type($result)";
}

def Filter : Std_RelOp<"filter"> {
  let arguments = (ins Rel:$input, Bool:$pred);
  let assemblyFormat = "$input `,` $pred attr-dict `:` type($result)";
}

def Project : Std_RelOp<"project"> {
  let arguments = (ins Rel:$input, Variadic<Scalar>:$exprs,
                    ListAttr<StrAttr>:$names, BoolAttr:$wildcard);
  let assemblyFormat = "$input `,` $exprs attr-dict `:` type($result)";
}

def Join : Std_RelOp<"join"> {
  let arguments = (ins Rel:$left, Rel:$right, Bool:$on, StrAttr:$kind);
  let assemblyFormat = "$left `,` $right `,` $on attr-dict `:` type($result)";
}

def Aggregate : Std_RelOp<"aggregate"> {
  let arguments = (ins Rel:$input, Variadic<Scalar>:$exprs,
                    I64Attr:$keys_len, ListAttr<AggSpec>:$aggs);
  let assemblyFormat = "$input `,` $exprs attr-dict `:` type($result)";
}

def Window : Std_RelOp<"window"> {
  let arguments = (ins Rel:$input, Variadic<Scalar>:$exprs,
                    ListAttr<WindowSpec>:$calls);
  let assemblyFormat = "$input `,` $exprs attr-dict `:` type($result)";
}

def Distinct : Std_RelOp<"distinct"> {
  let arguments = (ins Rel:$input);
  let assemblyFormat = "$input attr-dict `:` type($result)";
}

def Sort : Std_RelOp<"sort"> {
  let arguments = (ins Rel:$input, Variadic<Scalar>:$keys,
                    ListAttr<BoolAttr>:$asc);
  let assemblyFormat = "$input `,` $keys attr-dict `:` type($result)";
}

def Limit : Std_RelOp<"limit"> {
  let arguments = (ins Rel:$input, I64Attr:$limit, I64Attr:$offset);
  let assemblyFormat = "$input attr-dict `:` type($result)";
}

def SetOp : Std_RelOp<"setop"> {
  let arguments = (ins Rel:$left, Rel:$right, StrAttr:$kind);
  let assemblyFormat = "$left `,` $right attr-dict `:` type($result)";
}

def Cte : Std_Op<"cte", [Pure, Region]> {
  let arguments = (ins StrAttr:$name);
  let regions = (region AnyRegion:$body);
  let results = (outs Rel:$result);
}

def Subquery : Std_Op<"subquery", [Pure, Region]> {
  let arguments = (ins Rel:$outer);
  let regions = (region AnyRegion:$body);
  let results = (outs Rel:$result);
}

def RecursiveCte : Std_Op<"recursive_cte", [Pure, Region]> {
  let arguments = (ins Rel:$base, StrAttr:$name);
  let regions = (region AnyRegion:$step);
  let results = (outs Rel:$result);
}

// ---------------------------------------------------------------------------
// Scalar expressions
// ---------------------------------------------------------------------------

def Literal : Std_Op<"literal", [Pure]> {
  let arguments = (ins StrAttr:$kind, StrAttr:$value);
  let results = (outs Scalar:$result);
  let assemblyFormat = "attr-dict `:` type($result)";
}

def BoolLiteral : Std_Op<"bool_literal", [Pure]> {
  let arguments = (ins BoolAttr:$value);
  let results = (outs Bool:$result);
  let assemblyFormat = "attr-dict `:` type($result)";
}

def Arith : Std_Op<"arith", [Pure]> {
  let arguments = (ins Scalar:$lhs, Scalar:$rhs, StrAttr:$op);
  let results = (outs Scalar:$result);
  let assemblyFormat = "$lhs `,` $rhs attr-dict `:` type($result)";
}

def Compare : Std_Op<"compare", [Pure]> {
  let arguments = (ins Scalar:$lhs, Scalar:$rhs, StrAttr:$op);
  let results = (outs Bool:$result);
  let assemblyFormat = "$lhs `,` $rhs attr-dict `:` type($result)";
}

def Logic : Std_Op<"logic", [Pure]> {
  let arguments = (ins Bool:$lhs, Bool:$rhs, StrAttr:$op);
  let results = (outs Bool:$result);
  let assemblyFormat = "$lhs `,` $rhs attr-dict `:` type($result)";
}

def Not : Std_Op<"not", [Pure]> {
  let arguments = (ins Bool:$input);
  let results = (outs Bool:$result);
  let assemblyFormat = "$input attr-dict `:` type($result)";
}

def Concat : Std_Op<"concat", [Pure]> {
  let arguments = (ins Scalar:$lhs, Scalar:$rhs);
  let results = (outs Scalar:$result);
  let assemblyFormat = "$lhs `,` $rhs attr-dict `:` type($result)";
}

def Cast : Std_Op<"cast", [Pure]> {
  let arguments = (ins Scalar:$input, StrAttr:$target_type, StrAttr:$kind);
  let results = (outs Scalar:$result);
  let assemblyFormat = "$input attr-dict `:` type($result)";
}

def Function : Std_Op<"function", [Pure]> {
  let arguments = (ins Variadic<Scalar>:$args, StrAttr:$name);
  let results = (outs Scalar:$result);
  let assemblyFormat = "$args attr-dict `:` type($result)";
}

def Case : Std_Op<"case", [Pure]> {
  let arguments = (ins Variadic<Scalar>:$operands, BoolAttr:$has_else);
  let results = (outs Scalar:$result);
  let assemblyFormat = "$operands attr-dict `:` type($result)";
}

def IsNull : Std_Op<"is_null", [Pure]> {
  let arguments = (ins Scalar:$input, BoolAttr:$negated);
  let results = (outs Bool:$result);
  let assemblyFormat = "$input attr-dict `:` type($result)";
}

def InList : Std_Op<"in_list", [Pure]> {
  let arguments = (ins Scalar:$input, Variadic<Scalar>:$list, BoolAttr:$negated);
  let results = (outs Bool:$result);
  let assemblyFormat = "$input `,` $list attr-dict `:` type($result)";
}

def Between : Std_Op<"between", [Pure]> {
  let arguments = (ins Scalar:$input, Scalar:$low, Scalar:$high, BoolAttr:$negated);
  let results = (outs Bool:$result);
  let assemblyFormat = "$input `,` $low `,` $high attr-dict `:` type($result)";
}

def Like : Std_Op<"like", [Pure]> {
  let arguments = (ins Scalar:$input, Scalar:$pattern, BoolAttr:$negated,
                    StrAttr:$escape);
  let results = (outs Bool:$result);
  let assemblyFormat = "$input `,` $pattern attr-dict `:` type($result)";
}

// ---------------------------------------------------------------------------
// DML / terminators
// ---------------------------------------------------------------------------

def Insert : Std_Op<"insert", [Effectful]> {
  let arguments = (ins Table:$table, Rel:$input);
  let results = (outs Token:$result);
}

def Update : Std_Op<"update", [Effectful]> {
  let arguments = (ins Table:$table, Rel:$input, Bool:$pred);
  let results = (outs Token:$result);
}

def Delete : Std_Op<"delete", [Effectful]> {
  let arguments = (ins Table:$table, Bool:$pred);
  let results = (outs Token:$result);
}

def Return : Std_Op<"return", [Terminator]> {
  let arguments = (ins Any:$value);
  let assemblyFormat = "$value attr-dict";
}

def Yield : Std_Op<"yield", [Terminator]> {
  let arguments = (ins Variadic<Any>:$values);
  let assemblyFormat = "$values attr-dict";
}
