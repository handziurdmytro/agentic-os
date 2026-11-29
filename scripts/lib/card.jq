# Validation rules for one task card (mirror of tasks/schema.json). Input: card object.
# Output: array of error strings (empty when valid).
def required: ["id","title","status","milestone","kind","goal","why","acceptance","scope","deps","complexity","risk","tier","effort","advisor","context_budget_tokens","kb_refs","verify","attempts"];
def tiers: ["haiku","sonnet","opus","fable"];
def efforts: ["low","medium","high","xhigh","max"];
def str_re($re): type == "string" and test($re);
def strs: type == "array" and all(.[]; type == "string" and length > 0);
def chk($ok; $msg): if $ok then [] else [$msg] end;

def card_errors:
  if type != "object" then ["card is not a JSON object"] else
  . as $c
  | ((required - keys) | map("missing field: " + .))
  + ((keys - required) | map("unknown field: " + .))
  + chk(.id | str_re("^T-[0-9]{4}$"); "id must match ^T-[0-9]{4}$")
  + chk(.title | type == "string" and length >= 5 and length <= 80; "title: 5..80 chars")
  + chk(.status | IN("todo","in_progress","review","done","blocked"); "status: todo|in_progress|review|done|blocked")
  + chk(.milestone | str_re("^M[0-9]+$"); "milestone must match ^M[0-9]+$")
  + chk(.kind | str_re("^[a-z][a-z0-9-]*$"); "kind must be kebab-case")
  + chk(.goal | type == "string" and length >= 10; "goal: >= 10 chars")
  + chk(.why | type == "string" and length >= 10; "why: >= 10 chars")
  + chk(.acceptance | strs and length >= 1 and length <= 5; "acceptance: 1..5 non-empty strings")
  + chk(.scope | type == "object" and (keys == ["read","write"]) and (.read | strs) and (.write | strs and length >= 1); "scope: {read: [globs], write: [>=1 globs]} and nothing else")
  + chk(.deps | type == "array" and all(.[]; str_re("^T-[0-9]{4}$")) and (length == (unique | length)); "deps: unique T-NNNN ids")
  + chk(.deps | type == "array" and (index($c.id) | not); "deps: a card cannot depend on itself")
  + chk(.complexity | type == "number" and . == floor and . >= 1 and . <= 5; "complexity: integer 1..5")
  + chk(.risk | IN("low","medium","high"); "risk: low|medium|high")
  + chk(.tier | IN(tiers[]); "tier: haiku|sonnet|opus|fable")
  + chk(.effort | IN(efforts[]); "effort: low|medium|high|xhigh|max")
  + chk(.advisor | type == "boolean"; "advisor: boolean")
  + chk(.context_budget_tokens | type == "number" and . == floor and . >= 1000 and . <= 200000; "context_budget_tokens: integer 1000..200000")
  + chk(.kb_refs | type == "array" and all(.[]; str_re("^[a-z0-9][a-z0-9-]*$")); "kb_refs: kebab-case kb ids")
  + chk(.verify | strs and length >= 1; "verify: >= 1 non-empty commands")
  + chk(.attempts | type == "array"; "attempts: array")
  + ([.attempts[]? | select(
        type != "object"
        or ((["n","tier","effort","advisor","result","reason","date"] - keys) | length > 0)
        or ((keys - ["n","tier","effort","advisor","result","reason","report","date"]) | length > 0)
        or (.tier | IN(tiers[]) | not) or (.effort | IN(efforts[]) | not)
        or (.result | IN("pass","fail","blocked") | not)
        or (.date | str_re("^[0-9]{4}-[0-9]{2}-[0-9]{2}$") | not)
     )] | if length > 0 then ["attempts: \(length) malformed entr(y|ies)"] else [] end)
  end;

# Input: object id -> deps. Output: ids that are part of (or blocked by) a cycle.
def cyclic:
  {g: .} | until((.g | length) == 0 or .stuck;
    ([.g | to_entries[] | select(.value | length == 0) | .key]) as $ready
    | if ($ready | length) == 0 then .stuck = true
      else .g |= (with_entries(select(.key | IN($ready[]) | not)) | map_values(. - $ready)) end)
  | .g | keys;

# Input: object id -> deps. Output: array of waves (arrays of ids), dependencies first.
def waves:
  {g: ., w: []} | until((.g | length) == 0 or .stuck;
    ([.g | to_entries[] | select(.value | length == 0) | .key]) as $ready
    | if ($ready | length) == 0 then .stuck = true
      else .w += [$ready] | .g |= (with_entries(select(.key | IN($ready[]) | not)) | map_values(. - $ready)) end)
  | .w;

def ancestors($g; $id): ($g[$id] // []) as $d | ($d + ([$d[] | ancestors($g; .)] | add // [])) | unique;
def glob_prefix: sub("[*?\\[].*$"; "");
def overlaps($a; $b): ($a | glob_prefix) as $pa | ($b | glob_prefix) as $pb | ($pa | startswith($pb)) or ($pb | startswith($pa));
