import Lean
import Lean.Replay

open Lean Elab
namespace Workspace

private def diagnostic (line column : Nat) (text : String) : Json :=
  Json.mkObj [("line",toJson line),("column",toJson column),("text",toJson text)]

private def audit (decls : List (Name × ConstantInfo)) : CoreM (Array Name × Array Json) := do
  let mut used : NameSet := {}
  let mut names := #[]
  for (n,decl) in decls do
    for a in ← collectAxioms n do used := used.insert a
    if n.isInternal || isPrivateName n then continue
    let some range ← findDeclarationRangesCore? n | continue
    let kind := match decl with
      | .thmInfo _ => "theorem"
      | .defnInfo _ => "def"
      | .inductInfo _ => "inductive"
      | .opaqueInfo _ => "opaque"
      | _ => ""
    if !kind.isEmpty then
      names := names.push <| Json.mkObj [("name", toJson n.toString), ("kind", toJson kind),
        ("line", toJson range.selectionRange.pos.line)]
  return (used.toList.toArray, names)

private def placeholderGoals (cmd : Command.State) (src : String) : IO (Array String) := do
  let mut goals := #[]
  for tree in cmd.infoState.trees do
    let points := tree.foldInfo (init := #[]) fun ctx info acc => Id.run do
      let .ofTacticInfo t := info | return acc
      let some lo := t.stx.getPos? | return acc
      let some hi := t.stx.getTailPos? | return acc
      let text := (String.Pos.Raw.extract src lo hi).trimAscii.toString
      if text != "sorry" && text != "admit" then return acc
      return acc.push ({ctx with mctx := t.mctxBefore},t.goalsBefore)
    for (ctx,ids) in points do
      for id in ids do
        -- Pretty printing is supplemental. A stale metavariable from an
        -- incomplete tactic must not discard Lean's original diagnostics.
        try
          let goal ← ctx.runMetaM {} do return (← Meta.ppGoal id).pretty
          if !goals.contains goal then goals := goals.push goal
        catch _ => continue
  return goals

-- Cache imported environments and the last draft's snapshots. Lean checks
-- that a command is unchanged before reusing its state. The reference and
-- draft never reuse each other's snapshots.
private structure CacheData where
  imports : List (String × Environment) := []
  draft : Option (String × IncrementalState) := none
  reference : Option (String × IncrementalState) := none
private abbrev Cache := IO.Ref CacheData

private unsafe def elaborate (cache : Cache) (source : String) (reference : Bool)
    (incremental : Bool) : IO (Command.State × Environment) := do
  let ctx := Parser.mkInputContext source "Workspace.lean"
  let opts := Elab.async.set {} false
  let (header,ps,msgs) ← Parser.parseHeader ctx
  let key := reprStr (HeaderSyntax.imports header) ++ (if HeaderSyntax.isModule header then "module" else "")
  let prior ← cache.get
  let cached := prior.imports.find? fun i => i.1 == key && msgs.toList.isEmpty
  let (env,messages) ← match cached with
    | some i => pure (i.2,msgs)
    | none => do
      enableInitializersExecution
      let (env,messages) ← processHeader header opts msgs ctx
      if messages.toList.isEmpty then
        cache.modify fun c => {c with imports := (key,env) :: c.imports.take 1}
      pure (env,messages)
  let initial := Command.mkState (env.setMainModule `Workspace) messages opts
  if messages.hasErrors then return (initial, initial.env)
  if !incremental || !messages.toList.isEmpty then
    return ((← IO.processCommands ctx ps initial).commandState, initial.env)
  let previous := if reference then prior.reference else prior.draft
  let old := previous.bind fun (k,s) => if cached.isSome && k == key then some s else none
  let state ← IO.processCommandsIncrementally ctx ps initial old
  cache.modify fun c => if reference then {c with reference := some (key,state)}
                       else {c with draft := some (key,state)}
  return (state.commandState, initial.env)

-- Each piece is a Lean file. Ask Lean to parse its imports (including
-- module visibility) and determine its open scopes. The returned standalone
-- source is exactly the source passed to the final elaborator.
private structure Assembly where
  src : String
  origins : Array Json

private unsafe def assemble (cache : Cache) (pieces : Array String) (reference : Bool)
    : IO Assembly := do
  if pieces.size == 1 then return ⟨pieces[0]!, #[]⟩
  let mut headers := #[]
  let mut preludeNeeded := false
  let mut moduleNeeded := false
  for src in pieces do
    let ctx := Parser.mkInputContext src "Workspace.lean"
    let (h,_,msgs) ← Parser.parseHeader ctx
    if msgs.hasErrors then
      let errors ← msgs.toList.mapM fun m => m.data.toString
      throw (IO.userError s!"Invalid Lean module header: {String.intercalate "\n" errors}")
    preludeNeeded := preludeNeeded || !h.raw[1].isNone
    moduleNeeded := moduleNeeded || (HeaderSyntax.isModule h)
    headers := headers.push h
  let mut lines := #[]
  if moduleNeeded then lines := lines.push "module"
  if preludeNeeded then lines := lines.push "prelude"
  let mut origins := #[]
  for i in [:headers.size] do
    let h := headers[i]!
    let ctx := Parser.mkInputContext pieces[i]! "Workspace.lean"
    let imports := HeaderSyntax.imports h false
    for j in [:imports.size] do
      let imp := imports[j]!
      let text := if moduleNeeded then toString imp else s!"import {imp.module}"
      if lines.contains text then continue
      let pos := h.raw[2][j].getPos?.getD 0
      origins := origins.push <| toJson #[lines.size+1, i, (ctx.fileMap.toPosition pos).line, 1]
      lines := lines.push text
  for i in [:pieces.size] do
    let h := headers[i]!
    let src := pieces[i]!
    let ctx := Parser.mkInputContext src "Workspace.lean"
    let start := h.raw.getTailPos?.getD 0
    let base := (ctx.fileMap.toPosition start).line
    let body := (String.Pos.Raw.extract src start src.rawEndPos).splitOn "\n"
    let provider := i + 1 < pieces.size
    if moduleNeeded && !(HeaderSyntax.isModule h) then lines := lines.push "public section"
    else if provider then lines := lines.push "section"
    origins := origins.push <| toJson #[lines.size+1, i, base, body.length]
    lines := lines ++ body.toArray
    if provider then
      if src.contains "namespace" || src.contains "section" then
        let (probe, _) ← elaborate cache (String.intercalate "\n" lines.toList) reference true
        for scope in probe.scopes.take (probe.scopes.length - 1) do
          lines := lines.push (if scope.header.isEmpty then "end" else s!"end {Name.mkSimple scope.header}")
      else lines := lines.push "end"
  return ⟨String.intercalate "\n" lines.toList, origins⟩

private def theoremSignature (cmd : Command.State) (name : String) : Option ConstantVal := do
  let .thmInfo info ← cmd.env.constants.map₂.find? name.toName | none
  return info.toConstantVal

-- An inductive declaration also fixes its constructors, their order and
-- the parameters shared by its mutual block. Recursors carry reduction rules.
private def sameDeclaration (a b : ConstantInfo) : Bool :=
  a.toConstantVal == b.toConstantVal && match a, b with
  | .defnInfo x, .defnInfo y => x.safety == y.safety && x.value == y.value
  | .inductInfo x, .inductInfo y =>
    x.numParams == y.numParams && x.numIndices == y.numIndices &&
    x.all == y.all && x.ctors == y.ctors && x.numNested == y.numNested &&
    x.isRec == y.isRec && x.isUnsafe == y.isUnsafe && x.isReflexive == y.isReflexive
  | .ctorInfo x, .ctorInfo y => x == y
  | .recInfo x, .recInfo y => x == y
  | .thmInfo x, .thmInfo y => x == y
  | .opaqueInfo x, .opaqueInfo y => x == y
  -- Quotient primitives and foundational axioms may only come from imports.
  | _, _ => false

-- Equal pretty-printed goals can denote different propositions after
-- adding notation or changing a local definition. Compare the elaborated
-- terms and the local declarations reachable from the original statement.
private def sameTarget (reference actual : Environment) (target : Expr) : Bool := Id.run do
  let mut seen : NameSet := {}
  let mut todo := target.getUsedConstants
  while !todo.isEmpty do
    let n := todo.back!
    todo := todo.pop
    if seen.contains n then continue
    seen := seen.insert n
    match reference.constants.map₂.find? n, actual.constants.map₂.find? n with
    | none, none =>
      let owner := fun (env : Environment) =>
        (env.getModuleIdxFor? n).bind fun i => env.header.moduleNames[i]?
      let some origin := owner reference | return false
      if some origin != owner actual then return false
    | some a, some b =>
      if !sameDeclaration a b then return false
      for dep in a.getUsedConstantsAsSet do todo := todo.push dep
      if let .inductInfo ia := a then
        todo := todo ++ ia.all.toArray
    | _, _ => return false
  return true

private unsafe def verify (cache : Cache) (req : Json) : IO Json := do
  let incremental := (req.getObjValAs? Bool "incremental").toOption.getD false
  let statement := (req.getObjValAs? String "statement").toOption
  let pieces ← IO.ofExcept (req.getObjValAs? (Array String) "pieces")
  let mut expected := ""
  let mut refCmd := none
  if let .ok challenge := req.getObjValAs? (Array String) "challenge" then
    expected := (← assemble cache challenge true).src
    refCmd := some (← elaborate cache expected true incremental).1
  let assembly ← assemble cache pieces false
  let source := assembly.src
  let (cmd, imported) ← elaborate cache source false incremental
  let mut errors := #[]
  let mut gaps := #[]
  let mut goals := #[]
  let mut warnings := #[]
  let mut info := #[]
  for msg in cmd.messages.toList do
    let text ← msg.data.toString
    let entry := diagnostic msg.pos.line (msg.pos.column+1) text
    if msg.severity == .information then info := info.push entry
    else if msg.data.hasTag (· == `Tactic.unsolvedGoals) then
      gaps := gaps.push entry
      goals := goals.push text
    else if msg.data.hasTag (· == `hasSorry) then gaps := gaps.push entry
    else if msg.severity == .error then errors := errors.push entry
    else warnings := warnings.push entry
  let mut axioms := #[]
  let mut exports := #[]
  if errors.isEmpty then
    if let some probe := statement then
      let target ← IO.ofExcept (req.getObjValAs? String "target")
      if let .error message := Parser.runParserCategory cmd.env `term target then
        errors := errors.push (diagnostic 1 1 s!"Expected a single Lean proposition: {message}")
      let isProp := match cmd.env.constants.map₂.find? (Name.mkSimple probe) with
        | some (.defnInfo d) => d.type == mkSort .zero
        | _ => false
      if !isProp then
        errors := errors.push (diagnostic 1 1 "Expected a proposition of type Prop.")
    if let .ok name := req.getObjValAs? String "theorem" then
      match theoremSignature cmd name with
      | none => errors := errors.push (diagnostic 1 1 s!"Expected a theorem named '{name}' in this source.")
      | some actual =>
        if let some reference := refCmd then
          if let .ok target := req.getObjValAs? String "target" then
            if let .error message := Parser.runParserCategory reference.env `term target then
              errors := errors.push (diagnostic 0 0 s!"Expected a single Lean proposition: {message}")
          if reference.messages.hasErrors || theoremSignature reference name != some actual ||
              !sameTarget reference.env cmd.env actual.type then
            errors := errors.push (diagnostic 0 0 s!"Theorem '{name}' differs from the original target.")
    let context : Core.Context := {
      fileName := "Workspace.lean", fileMap := default
      initHeartbeats := ← IO.getNumHeartbeats }
    let (used,names) ← (audit cmd.env.constants.map₂.toList).toIO' context {env := cmd.env}
    axioms := used
    if statement.isNone then exports := names
    for a in axioms do
      if a == `sorryAx then
        if gaps.isEmpty then gaps := gaps.push (diagnostic 1 1 "A declaration depends on sorryAx.")
      else if (cmd.env.constants.map₂.find? a).isSome ||
              ![`propext,`Quot.sound,`Classical.choice].contains a then
        errors := errors.push (diagnostic 1 1 s!"Unapproved axiom '{a}'.")
  -- Replay the actual local declarations using Lean's kernel against the
  -- original imported environment, independently of elaborator options.
  -- This trusts the selected toolchain, imports and local metaprograms.
  let mut replayed := false
  if errors.isEmpty && gaps.isEmpty then
    try
      let _ ← imported.toKernelEnv.replay (Std.HashMap.ofList cmd.env.constants.map₂.toList)
      replayed := true
    catch e =>
      errors := errors.push (diagnostic 1 1 s!"Kernel replay failed: {e}")
  -- A gap in a statement or its definitions is an input error. There
  -- is no proof obligation here and no theorem to export.
  if statement.isSome then errors := errors ++ gaps
  else if !gaps.isEmpty then goals := goals ++ (← placeholderGoals cmd source)
  let status := if !errors.isEmpty then "repair" else if statement.isSome then "valid"
                else if !gaps.isEmpty then "open" else "checked"
  return Json.mkObj [("status",toJson status),("errors",toJson errors),("gaps",toJson gaps),
    ("source",toJson source), ("expected",toJson expected), ("origins",toJson assembly.origins),
    ("exports",toJson exports), ("leanVersion",toJson Lean.versionString), ("kernelReplay",toJson replayed),
    ("warnings",toJson warnings),("info",toJson info),("goals",toJson goals),("axioms",toJson (axioms.map Name.toString))]

unsafe def serve : IO Unit := do
  initSearchPath (← findSysroot)
  let input ← IO.getStdin
  let output ← IO.getStdout
  let cache : Cache ← IO.mkRef {}
  output.putStrLn "propolis-ready"
  output.flush
  -- Keep elaborated code's normal I/O off the protocol streams.
  IO.withStdin (IO.FS.Stream.ofBuffer (← IO.mkRef {})) <| IO.withStdout (← IO.getStderr) do
    repeat
      let line ← input.getLine
      if line.isEmpty then break
      let req ← IO.ofExcept (Json.parse line)
      let token ← IO.ofExcept (req.getObjValAs? String "token")
      let result ← try verify cache req
                   catch e => pure (Json.mkObj [("failure",toJson e.toString)])
      output.putStrLn (token ++ result.compress)
      output.flush

end Workspace

unsafe def main : IO Unit := Workspace.serve
