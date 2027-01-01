import Lean.Elab.Frontend
import Lean.Util.CollectAxioms
import Lean.Util.FoldConsts
import Lean.Replay
import Lake.Build.Trace

open Lean Elab
namespace Workspace

private def diagnostic (line column : Nat) (text : String) : Json :=
  Json.mkObj [("line",toJson line),("column",toJson column),("text",toJson text)]

private def audit (includeExports : Bool) : CoreM (Array Name × Array Json) := do
  let decls := (← getEnv).constants.map₂
  let mut imports : NameSet := {}
  let mut used : NameSet := {}
  let mut names := #[]
  -- Audit the entire kernel module, including unused and private declarations.
  -- Each local type and body (even opaque ones) is visited once. Only edges
  -- into imports need Lean's transitive axiom lookup.
  for (n,decl) in decls do
    if let .axiomInfo _ := decl then used := used.insert n
    for dep in decl.getUsedConstantsAsSet do
      if !decls.contains dep then imports := imports.insert dep
    if !includeExports || n.isInternal || isPrivateName n then continue
    let kind := match decl with
      | .thmInfo _ => "theorem"
      | .defnInfo _ => "def"
      | .inductInfo _ => "inductive"
      | .opaqueInfo _ => "opaque"
      | _ => ""
    if kind.isEmpty then continue
    let some range ← findDeclarationRangesCore? n | continue
    names := names.push <| Json.mkObj [("name", toJson n.toString), ("kind", toJson kind),
      ("line", toJson range.selectionRange.pos.line)]
  for dep in imports do
    for a in ← collectAxioms dep do used := used.insert a
  -- Preserve the previous order for exports sharing a source line.
  return (used.toList.toArray, names.reverse)

-- One "unsolved goals" diagnostic can contain several proof obligations.
-- Preserve their printing contexts and leave the original message in gaps.
private def individualGoals : MessageData → List MessageData
  | .ofGoal g => [.ofGoal g]
  | .compose a b => individualGoals a ++ individualGoals b
  | .withContext c m => (individualGoals m).map (.withContext c ·)
  | .withNamingContext n m => (individualGoals m).map (.withNamingContext n ·)
  | .tagged _ m | .group m | .nest _ m | .ofWidget _ m => individualGoals m
  | _ => []

private def placeholderGoals (cmd : Command.State) (src : String) : IO (Array String) := do
  let mut goals := #[]
  for tree in cmd.infoState.trees do
    let points := tree.foldInfo (init := #[]) fun ctx info acc => Id.run do
      let .ofTacticInfo t := info | return acc
      let some lo := t.stx.getPos? | return acc
      let some hi := t.stx.getTailPos? | return acc
      let text := (String.Pos.Raw.extract src lo hi).trimAscii.toString
      if text != "sorry" && text != "admit" then return acc
      -- A placeholder consumes the focused goal only. Later tactics may
      -- solve the other goals that were waiting at this point.
      let some id := t.goalsBefore.head? | return acc
      return acc.push ({ctx with mctx := t.mctxBefore},id)
    let mut seen := #[]
    for (ctx,id) in points do
      if seen.contains id then continue
      seen := seen.push id
      -- Pretty printing is supplemental. A stale metavariable from an
      -- incomplete tactic must not discard Lean's original diagnostics.
      try
        let goal ← ctx.runMetaM {} do return (← Meta.ppGoal id).pretty
        goals := goals.push goal
      catch _ => continue
  return goals

-- Cache imported environments and the last draft's snapshots. Lean checks
-- that a command is unchanged before reusing its state. The reference and
-- draft never reuse each other's snapshots.
-- Source-only data. Reuse never bypasses elaboration or kernel checks.
private structure Piece where
  src : String
  isModule : Bool
  preludeFlag : Bool
  imports : Array ((String × String) × Nat)
  base : Nat
  body : Array String
  deriving Inhabited

-- Incremental states belong to the exact environment that created them.
private structure Loaded where
  key : String
  env : Environment
  draft : Option IncrementalState := none
  reference : Option IncrementalState := none

private structure CacheData where
  providers : Array Piece := #[]
  loaded : Option Loaded := none
  retire : Bool := false
private abbrev Cache := IO.Ref CacheData

private unsafe def elaborate (cache : Cache) (source : String) (reference : Bool)
    (incremental : Bool) : IO (Command.State × Environment × Option IncrementalState) := do
  let ctx := Parser.mkInputContext source "Workspace.lean"
  let opts := Elab.async.set {} false
  let (header,ps,msgs) ← Parser.parseHeader ctx
  let key := reprStr (HeaderSyntax.imports header) ++ (if HeaderSyntax.isModule header then "module" else "")
  let cached := (← cache.get).loaded.filter fun c => c.key == key && msgs.toList.isEmpty
  let (loaded,messages) ← match cached with
    | some c => pure (c,msgs)
    | none => do
      -- Lean extensions can retain imported regions for the life of the
      -- process. Finish this request, then retire a worker that switched.
      cache.modify fun c => { c with loaded := none, retire := c.retire || c.loaded.isSome }
      enableInitializersExecution
      let (env,messages) ← processHeader header opts msgs ctx
      -- processHeader converts import IO errors into diagnostics on an
      -- empty environment. A valid header that failed to load supplies no
      -- basis for a proof verdict or for caching this worker.
      if !msgs.hasErrors && messages.hasErrors then
        let errors ← messages.toList.mapM fun m => m.data.toString
        throw (IO.userError s!"Cannot load Lean imports: {String.intercalate "\n" errors}")
      pure ({ key, env : Loaded },messages)
  let initial := Command.mkState (loaded.env.setMainModule `Workspace) messages opts
  if messages.hasErrors then return (initial, initial.env, none)
  let previous := if reference then loaded.reference else loaded.draft
  let state ← IO.processCommandsIncrementally ctx ps initial (if incremental then previous else none)
  if messages.toList.isEmpty then
    let next := if !incremental then loaded
                else if reference then {loaded with reference := some state}
                else {loaded with draft := some state}
    cache.modify fun c => {c with loaded := some next}
  return (state.commandState, initial.env, some state)

-- Each piece is a Lean file. Ask Lean to parse its imports (including
-- module visibility) and determine its open scopes. The returned standalone
-- source is exactly the source passed to the final elaborator.
private structure Assembly where
  src : String
  origins : Array (Array Nat)

private def parsePiece (src : String) (provider : Bool) : IO Piece := do
  let ctx := Parser.mkInputContext src "Workspace.lean"
  let (h,_,msgs) ← Parser.parseHeader ctx
  if msgs.hasErrors then
    let errors ← msgs.toList.mapM fun m => m.data.toString
    throw (IO.userError s!"Invalid Lean module header: {String.intercalate "\n" errors}")
  let imports := HeaderSyntax.imports h false
  let mut names := #[]
  for j in [:imports.size] do
    let pos := h.raw[2][j].getPos?.getD 0
    let imp := imports[j]!
    names := names.push ((toString imp, toString imp.module), (ctx.fileMap.toPosition pos).line)
  let start := h.raw.getTailPos?.getD 0
  let raw := (String.Pos.Raw.extract src start src.rawEndPos).splitOn "\n"
  let body := raw.dropWhile (·.trimAscii.isEmpty)
  let base := (ctx.fileMap.toPosition start).line + (raw.length - body.length)
  let body := if provider then (body.reverse.dropWhile (·.trimAscii.isEmpty)).reverse else body
  return ⟨src, HeaderSyntax.isModule h, !h.raw[1].isNone, names, base, body.toArray⟩

private unsafe def assemble (cache : Cache) (pieces : Array String) (reference : Bool)
    : IO Assembly := do
  if pieces.size == 1 then return ⟨pieces[0]!, #[]⟩
  let prior := (← cache.get).providers
  let mut parsed := #[]
  for i in [:pieces.size] do
    let src := pieces[i]!
    let provider := i + 1 < pieces.size
    let piece ← match prior[i]? with
      | some piece => if provider && piece.src == src then pure piece else parsePiece src provider
      | none => parsePiece src provider
    parsed := parsed.push piece
  if !reference then cache.modify fun c => {c with providers := parsed.pop}
  let moduleNeeded := parsed.any (·.isModule)
  let mut lines := #[]
  if moduleNeeded then lines := lines.push "module"
  if parsed.any (·.preludeFlag) then lines := lines.push "prelude"
  let mut origins := #[]
  let mut seen : Std.HashSet String := {}
  for i in [:parsed.size] do
    for ((fullName, name), line) in parsed[i]!.imports do
      let text := if moduleNeeded then fullName else s!"import {name}"
      if seen.contains text then continue
      seen := seen.insert text
      origins := origins.push #[lines.size+1, i, line, 1]
      lines := lines.push text
  for i in [:parsed.size] do
    let piece := parsed[i]!
    let src := piece.src
    let provider := i + 1 < parsed.size
    if !lines.isEmpty then lines := lines.push ""
    if moduleNeeded && !piece.isModule then lines := lines.push "public section"
    else if provider then lines := lines.push "section"
    origins := origins.push #[lines.size+1, i, piece.base, piece.body.size]
    lines := lines ++ piece.body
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

-- Both source ranges and command snapshots are monotone. Avoid scanning
-- every preceding helper again for each declaration in a long proof.
private def firstWhere? {α : Type} (items : Array α) (p : α → Bool) : Option α := Id.run do
  let mut lo := 0
  let mut hi := items.size
  while lo < hi do
    let mid := (lo + hi) / 2
    let some x := items[mid]? | return none
    if p x then hi := mid else lo := mid + 1
  return items[lo]?

-- Tactic auxiliaries may have no source range. Only then index the
-- snapshots to find the first command whose environment contains the name.
private abbrev Snapshot := Language.Lean.CommandParsedSnapshot

private def commandIndex (state : IncrementalState) : Array Snapshot := Id.run do
  let mut commands := #[]
  let mut snap := state.initialSnap
  repeat
    commands := commands.push snap
    let some next := snap.nextCmdSnap? | return commands
    snap := next.task.get

private def declarationLine (commands : Thunk (Array Snapshot)) (name : Name) : CoreM (Option Nat) := do
  if let some range ← findDeclarationRangesCore? name then
    return some range.selectionRange.pos.line
  let some snap := firstWhere? commands.get fun s =>
    s.elabSnap.resultSnap.get.cmdState.env.constants.map₂.contains name | return none
  let fileMap := (← read).fileMap
  return snap.stx.getPos?.map fun pos => (fileMap.toPosition pos).line

-- Traverse declarations before collapsing them to records. Two theorems
-- written in one piece need not use the same inputs. Imported constants
-- belong to the Lean environment and have no workspace record.
private def proofTrace (state : IncrementalState) (assembly : Assembly) (root : Name)
    (last : Nat) : CoreM Json := do
  let localDecls := state.commandState.env.constants.map₂
  let commands := Thunk.mk fun _ => commandIndex state
  let mut owners : Std.HashMap Name (Option Nat) := {}
  let mut todo := #[(root, last)]
  let mut edges : Std.HashSet (Nat × Nat) := {}
  let mut complete := true
  while !todo.isEmpty do
    let (name, consumer) := todo.back!
    todo := todo.pop
    let some decl := localDecls.find? name | continue
    let first := !owners.contains name
    if first then
      let line ← declarationLine commands name
      let owner := line.bind fun l => do
        let a ← firstWhere? assembly.origins fun a => l < a[0]! + a[3]!
        guard (a[0]! ≤ l)
        return a[1]!
      owners := owners.insert name owner
    let some piece := owners[name]! | complete := false; continue
    if piece > consumer || (name == root && piece != last) then
      complete := false
      continue
    if piece < consumer then edges := edges.insert (consumer, piece)
    if first then
      for dep in decl.getUsedConstantsAsSet do todo := todo.push (dep, piece)
  return Json.mkObj [("complete", toJson complete), ("edges", toJson edges.toArray)]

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

-- The seal describes the proposition and the declarations it actually uses.
-- Encode shared terms once, using de Bruijn indices instead of binder names.
-- The Rust side hashes this stream. Lean's built-in Expr hash is only 32 bits.
private structure Objective where
  ids : Std.HashMap Expr Nat := {}
  entries : Array String := #[]
  pending : Array Name := #[]

private partial def intern (e : Expr) : StateM Objective Nat := do
  let e := e.consumeMData
  if let some i := (← get).ids[e]? then return i
  let label ← match e with
    | .app f x => pure s!"app {← intern f} {← intern x}"
    | .lam _ t b _ => pure s!"lam {← intern t} {← intern b}"
    | .forallE _ t b _ => pure s!"forall {← intern t} {← intern b}"
    | .letE _ t v b _ => pure s!"let {← intern t} {← intern v} {← intern b}"
    | .proj n i x => do
      modify fun s => {s with pending := s.pending.push n}
      pure s!"proj {reprStr n} {i} {← intern x}"
    | .const n ls => do
      modify fun s => {s with pending := s.pending.push n}
      pure s!"const {reprStr (n,ls)}"
    | _ => pure (reprStr e)
  let i := (← get).entries.size
  modify fun s => {s with entries := s.entries.push label, ids := s.ids.insert e i}
  return i

private def objectiveIdentity (env : Environment) (target : Expr) : Except String Json := do
  let kernel := env.toKernelEnv
  let mut data := ((intern target).run {}).2
  let mut seen : NameSet := {}
  while !data.pending.isEmpty do
    let n := data.pending.back!
    data := {data with pending := data.pending.pop}
    if seen.contains n then continue
    seen := seen.insert n
    let some decl := kernel.find? n | throw s!"Missing objective declaration '{n}'"
    let (ty, next) := (intern decl.type).run data
    data := next
    -- A theorem's type matters here. Its proof is irrelevant to the
    -- proposition and the axiom audit checks it separately.
    let mut kind := toString decl.ctorIdx
    match decl with
    | .defnInfo _ | .opaqueInfo _ =>
      let (v, next) := (intern (decl.value! (allowOpaque := true))).run data
      data := next
      kind := s!"{kind} {v}"
    | .inductInfo d =>
      data := {data with pending := data.pending ++ d.all.toArray ++ d.ctors.toArray}
      kind := s!"{kind} {reprStr (d.numParams, d.all, d.ctors)}"
    | .recInfo d => data := {data with pending := data.pending ++ d.all.toArray}
    | _ => pure ()
    data := {data with entries := data.entries.push s!"decl {reprStr (n,decl.levelParams)} {ty} {kind}"}
  return toJson data.entries

-- Lake records its own normalized source hash in each local module trace.
-- Fetched artifacts and older Lake versions can lack these input records.
private def checkTrace (obj src : System.FilePath) : IO Bool := do
  let trace := obj.withExtension "trace"
  if !(← trace.pathExists) then return false
  let .ok data := Json.parse (← IO.FS.readFile trace) | return false
  let .ok inputs := data.getObjValAs? (Array (String × Json)) "inputs" | return false
  let path ← realPathNormalized src
  for (caption,value) in inputs do
    if !caption.endsWith ".lean" then continue
    let input : System.FilePath := ⟨caption⟩
    if !(← input.pathExists) || (← realPathNormalized input) != path then continue
    let .ok expected := fromJson? (α := Lake.Hash) value | continue
    if Lake.Hash.ofText (← IO.FS.readFile src) != expected then
      throw (IO.userError s!"Lean source {src} differs from its Lake build trace. Rebuild before pinning or certifying.")
    return true
  return false

-- A fresh compiler can still read a stale .olean. Check the actual transitive
-- imports, including modules brought in by helpers. Resolve one search root per
-- package so a Mathlib import does not require a filesystem walk per module.
private def checkImports (env : Environment) : IO Json := do
  let project ← realPathNormalized (← IO.currentDir)
  let build := project / ".lake" / "build" / "lib" / "lean"
  let sources ← getSrcSearchPath
  let mut roots : Std.HashMap Name System.FilePath := {}
  let mut artifacts := 0
  let mut checked := 0
  let mut traced := 0
  for mod in env.header.moduleNames do
    let pkg := mod.getRoot
    let dir ← match roots[pkg]? with
      | some dir => pure dir
      | none => realPathNormalized ((← findOLean pkg).parent.getD ".")
    roots := roots.insert pkg dir
    if dir != project && dir != build then continue
    artifacts := artifacts + 1
    let obj := modToFilePath dir mod "olean"
    let src ← if dir == project then pure (obj.withExtension "lean") else do
      let source ← sources.findModuleWithExt "lean" mod
      pure (source.getD (modToFilePath project mod "lean"))
    if !(← src.pathExists) then continue
    if compare (← obj.metadata).modified (← src.metadata).modified == .lt then
      throw (IO.userError s!"Compiled import {mod} is older than its source. Rebuild it before pinning or certifying.")
    if dir == build && (← checkTrace obj src) then traced := traced + 1
    checked := checked + 1
  return Json.mkObj [("scope", toJson "compiledImports"), ("rebuiltFromSource", toJson false),
    ("projectModules", toJson artifacts), ("sourceTimesChecked", toJson checked),
    ("sourceHashesChecked", toJson traced)]

private structure HelperTarget where
  name : String
  target : String
  challenge : String
  deriving FromJson

-- Compare every theorem to its own isolated statement, even when several
-- consecutive helper proofs share a single elaboration and kernel replay.
private def checkTarget (cmd reference : Command.State) (name target : String) : Option String := Id.run do
  if let .error message := Parser.runParserCategory reference.env `term target then
    return some s!"Expected a single Lean proposition: {message}"
  let some actual := theoremSignature cmd name | return some s!"Expected a theorem named '{name}' in this source."
  if reference.messages.hasErrors || theoremSignature reference name != some actual ||
      !sameTarget reference.env cmd.env actual.type then
    return some s!"Theorem '{name}' differs from the original target."
  return none

private unsafe def verify (cache : Cache) (req : Json) : IO Json := do
  let incremental := (req.getObjValAs? Bool "incremental").toOption.getD false
  let statement := (req.getObjValAs? String "statement").toOption
  let pieces ← IO.ofExcept (req.getObjValAs? (Array String) "pieces")
  let assembleReference (raw : Json) : IO Assembly := do
    let count ← IO.ofExcept (req.getObjValAs? Nat "definitionCount")
    if count >= pieces.size then throw (IO.userError "Invalid Lean definition prefix")
    let head ← IO.ofExcept raw.getStr?
    assemble cache ((pieces.take count).push head) true
  let mut expected := ""
  let mut refCmd := none
  if let .ok challenge := req.getObjVal? "challenge" then
    expected := (← assembleReference challenge).src
    refCmd := some (← elaborate cache expected true incremental).1
  let assembly ← assemble cache pieces false
  let source := assembly.src
  let (cmd, imported, state) ← elaborate cache source false incremental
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
      let parts := individualGoals msg.data
      if parts.isEmpty then goals := goals.push text
      else for goal in parts do goals := goals.push (← goal.toString)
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
      let some reference := refCmd | throw (IO.userError "Missing reference theorem")
      let target ← IO.ofExcept (req.getObjValAs? String "target")
      if let some message := checkTarget cmd reference name target then
        errors := errors.push (diagnostic 0 0 message)
    if let .ok raw := req.getObjVal? "references" then
      let refs ← IO.ofExcept (fromJson? (α := Array HelperTarget) raw)
      for item in refs do
        let (reference, _, _) ← elaborate cache item.challenge true false
        if let some message := checkTarget cmd reference item.name item.target then
          errors := errors.push (diagnostic 0 0 message)
    let context : Core.Context := {
      fileName := "Workspace.lean", fileMap := default
      initHeartbeats := ← IO.getNumHeartbeats }
    let (used,names) ← (audit statement.isNone).toIO' context {env := cmd.env}
    axioms := used
    exports := names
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
      let decls : Std.HashMap Name ConstantInfo :=
        cmd.env.constants.foldStage2 (fun m n decl => m.insert n decl) {}
      let _ ← imported.toKernelEnv.replay decls
      replayed := true
    catch e =>
      errors := errors.push (diagnostic 1 1 s!"Kernel replay failed: {e}")
  -- A gap in a statement or its definitions is an input error. There
  -- is no proof obligation here and no theorem to export.
  if statement.isSome then errors := errors ++ gaps
  else if !gaps.isEmpty then goals := goals ++ (← placeholderGoals cmd source)
  let result := Json.mkObj [("errors",toJson errors),("gaps",toJson gaps),
    ("source",toJson source), ("expected",toJson expected), ("origins",toJson assembly.origins),
    ("exports",toJson exports), ("leanVersion",toJson Lean.versionString), ("kernelReplay",toJson replayed),
    ("warnings",toJson warnings),("info",toJson info),("goals",toJson goals),("axioms",toJson (axioms.map Name.toString))]
  if !replayed then return result
  let mut traced := result
  if let .ok name := req.getObjValAs? String "theorem" then
    if let some state := state then
      -- A missing trace cannot weaken or invalidate the independent replay.
      try
        let trace ← if pieces.size == 1 then
            pure (Json.mkObj [("complete", toJson true), ("edges", Json.arr #[])])
          else
            (proofTrace state assembly name.toName (pieces.size - 1)).toIO'
              {fileName := "Workspace.lean", fileMap := state.inputCtx.fileMap} {env := cmd.env}
        traced := result.setObjVal! "proofTrace" trace
      catch _ => pure ()
  let result ← if (req.getObjValAs? Bool "checkImports").toOption.getD false then
      pure (traced.setObjVal! "importCheck" (← checkImports imported))
    else pure traced
  let .ok direction := req.getObjValAs? String "objective" | return result
  let target ← match statement with
    | some probe => do
      let some (.defnInfo d) := cmd.env.constants.map₂.find? (Name.mkSimple probe)
        | throw (IO.userError "Missing objective declaration")
      pure d.value
    | none => do
      let name ← IO.ofExcept (req.getObjValAs? String "theorem")
      let some thm := theoremSignature cmd name | throw (IO.userError "Missing objective theorem")
      if direction != "refutes" then pure thm.type else
        let t := thm.type.consumeMData
        unless t.isAppOfArity ``Not 1 do throw (IO.userError "Expected a negated objective")
        pure t.appArg!
  -- Module imports hide private implementation bodies. Compare the module
  -- against the workspace statement before hashing in its original environment.
  let mut objectiveEnv := cmd.env
  if let .ok original := req.getObjVal? "original" then
    let canonical ← assembleReference original
    let (reference, _, _) ← elaborate cache canonical.src true incremental
    let name ← IO.ofExcept (req.getObjValAs? String "theorem")
    let some actual := theoremSignature cmd name | throw (IO.userError "Missing publication theorem")
    if reference.messages.hasErrors || theoremSignature reference name != some actual ||
        !sameTarget reference.env cmd.env actual.type then
      throw (IO.userError "Publication module changed the original objective")
    objectiveEnv := reference.env
  return result.setObjVal! "objective" (← IO.ofExcept (objectiveIdentity objectiveEnv target))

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
      let session ← cache.get
      let reusable := session.loaded.isSome && !session.retire
      output.putStrLn (token ++ (result.setObjVal! "reusable" (toJson reusable)).compress)
      output.flush

end Workspace

unsafe def main : IO Unit := Workspace.serve
