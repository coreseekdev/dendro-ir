// Dendro ODS-like TableGen base schema.
//
// This file is parsed by LLVM TableGen (llvm-tblgen) and consumed by the
// dendro Rust backend.  It deliberately mirrors the parts of MLIR's OpBase.td
// that dendro needs, without pulling in MLIR's C++ runtime.
//
// Markers: TableGen core has no built-in ins/outs/region/successor dag
// operators; defining them as empty records lets the ODS surface use the same
// spelling as MLIR (.td) files.

def ins;
def outs;
def region;
def successor;

class Dialect<string name> {
  string dialectName = name;
}

class Type<string name> {
  string typeName = name;
}

class Attr<string name> {
  string attrName = name;
}

class Trait<string name> {
  string traitName = name;
}

// ---- Type constraints -----------------------------------------------------

class Variadic<Type t> : Type<"variadic"> {
  Type elem = t;
}

class Optional<Type t> : Type<"optional"> {
  Type elem = t;
}

class AnyOf<list<Type> ts> : Type<"anyof"> {
  list<Type> alts = ts;
}

// ---- Attribute constraints ------------------------------------------------

class ListAttr<Attr a> : Attr<"list"> {
  Attr elem = a;
}

class OptionalAttr<Attr a> : Attr<"optional"> {
  Attr elem = a;
}

class DefaultValuedAttr<Attr a, string default> : Attr<"default"> {
  Attr elem = a;
  string defaultValue = default;
}

// ---- Traits ---------------------------------------------------------------

def Pure : Trait<"Pure">;
def Effectful : Trait<"Effectful">;
def Terminator : Trait<"Terminator">;
def Region : Trait<"Region">;
def Symbol : Trait<"Symbol">;
def Hint : Trait<"Hint">;
def Droppable : Trait<"Droppable">;

// ---- Core records ---------------------------------------------------------

def Dendro : Dialect<"dendro">;

def Rel : Type<"rel">;
def Plan : Type<"plan">;
def Expr : Type<"expr">;
def Scalar : Type<"scalar">;
def Bool : Type<"bool">;
def Table : Type<"table">;
def Token : Type<"token">;
def Any : Type<"any">;

def StrAttr : Attr<"str">;
def I64Attr : Attr<"i64">;
def BoolAttr : Attr<"bool">;
def ColIdAttr : Attr<"col_id">;

// A region/successor operand marker for the simple (one-region) case.
def AnyRegion;
def AnySuccessor;

class Op<Dialect d, string mnemonic, list<Trait> traits = []> {
  Dialect dialect = d;
  string opName = mnemonic;
  list<Trait> opTraits = traits;

  dag arguments = (ins);
  dag results = (outs);
  dag regions = (region);
  dag successors = (successor);

  string assemblyFormat = "";
  string portability = "portable";
  bit hasVerifier = 0;
}

// A relation-to-relation op: one Rel result, optional extra operands.
class RelOp<string mnemonic, list<Trait> traits = []>
    : Op<Dendro, mnemonic, traits> {
  let results = (outs Rel:$result);
}