include "base.td"

// Attribute payloads that are structurally nested.  Replaces the current
// ad-hoc dotted keys such as `aggs.<i>.func`.
def AggSpec : Attr<"agg_spec"> {
  string summary = "one aggregate call: func/distinct/is_star/arg_index";
}

def Filter : RelOp<"filter"> {
  let arguments = (ins Rel:$input, Bool:$pred);
  let assemblyFormat = "$input `,` $pred attr-dict `:` type($result)";
}

def Field : Op<Dendro, "field", [Pure]> {
  let arguments = (ins Rel:$input, I64Attr:$index, StrAttr:$name);
  let results = (outs Scalar:$result);
  let assemblyFormat = "$input `,` $index attr-dict `:` type($result)";
}

def Aggregate : RelOp<"aggregate"> {
  let arguments = (ins Rel:$input, Variadic<Scalar>:$exprs,
                    I64Attr:$keys_len, ListAttr<AggSpec>:$aggs);
  let regions = (region);
  let assemblyFormat = "$input `,` $exprs attr-dict `:` type($result)";
}

def RecursiveCte : Op<Dendro, "recursive_cte", [Pure, Region]> {
  let arguments = (ins Rel:$base);
  let regions = (region AnyRegion:$step);
  let results = (outs Rel:$result);
}