# Workspace viewer

Run `propolis ui` to open Home or `propolis ui --project DIR` to follow a project.

## macOS and Linux

Keep the command running while you use the browser tab. If the browser doesn't open, use the private link printed in the terminal. The viewer listens on loopback and exits after two minutes without a connected page. Press **Ctrl+C** to stop it immediately. The project service runs independently.

Each launch follows one browser tab. Reopening its private link moves the viewer to the new tab and reloads the current workspace data. View settings and the last session are stored with this installation's project list.

Archive dialogs use system dialogs on macOS and Zenity or KDialog on Linux. Automatic opening and offscreen PNG capture are Windows features.

## Windows desktop

Follow an investigation while agents work. The read-only viewer ships in `propolis.exe` for Windows x64. Only the viewer needs the Microsoft Edge WebView2 Runtime.

The first agent to open or use a persistent investigation after you sign in to Windows opens the viewer. Other agents share that window without taking focus or changing your selection. Choose **Workspaces** or press **Ctrl+O** to switch.

Close the window to keep it closed until your next Windows sign-in. To turn off automatic opening across sign-ins, run `propolis ui --auto off`. Use `propolis ui --auto on` to enable it for the next agent request. These commands set a preference for this installation and [session directory](../../docs/operations.md#share-a-project-service). They leave any open window alone. If startup fails, agents retry at most once per minute. You can still launch the viewer manually at any time.

Double-click `propolis.exe` or run `propolis ui` to open Home or bring the existing window forward. Select the Propolis logo in a workspace to return Home. Search active and saved investigations by title, project or agent. An explicit project or root opens directly. The viewer can read saved work without a service.

The Windows executable uses the [console allocation policy](https://learn.microsoft.com/en-us/windows/console/console-allocation-policy) so shells can wait for commands and capture their exit codes. Windows 11 24H2 and later skip console creation when launched from Explorer. Older versions may briefly show a console before the viewer detaches.

Select **.prop** beside a session to export its entire project, including all investigations, history and eligible files. Choose a new filename. **Import .prop** restores a separate copy in a new folder named after the archive under the parent folder you select. Existing files and projects are preserved. Imported verification results are historical until rechecked.

Set `PROPOLIS_NO_UI=1` in an agent's environment to suppress automatic opening just for that process and its children. CI and in-memory runs skip automatic opening. If the agent runs in a host that restricts desktop access or terminates child processes, open the viewer manually.

For a direct connection, **drag the project folder onto `propolis.exe`** in File Explorer. This works even when the agent cannot share its recent project list. You can also use the project directory and optional investigation UUID from the agent's `open` response. On Windows this response includes the executable path and a reusable `uiArgs` array.

```powershell
propolis ui --project DIR
propolis ui --project DIR --root UUID
```

Use `propolis ui --library DIR` to include projects up to two levels below a trusted directory. **Saved** means the viewer reads committed updates directly from disk. Earlier Lean checks remain historical in this mode. In-memory sessions have no database to watch.

## Navigate an investigation

Start at **Objective**. **Work areas** nests topics such as **Graph theory / Packing**. Folder counts and area filters include all subareas. Records without an area appear under their kind. **Agents** groups records by the author of the current revision. Filter by area, status, type or agent.

Large investigations open with the selected path expanded. Search or follow a link to reveal the corresponding folder and page. In **Details**, **Open statements** lists unanswered questions. **Needs attention** lists stale work, warnings and unsuccessful checks. The switch beside **Document** and **Map** pauses updates in this window while agents keep working.

| Shortcut | Action |
| --- | --- |
| Ctrl+O | Refresh the workspace list and switch investigations |
| Ctrl+K or / | Search titles, notation, source and output in the current investigation |
| Alt+Left / Alt+Right | Go back or forward, restoring reading positions |
| Ctrl+B / Ctrl+J | Toggle the sidebar or the Info menu with workspace details |
| Esc | Go back in a menu or close it |

Drag a divider to resize a pane or focus it and use the left and right arrow keys. Double-click or press **Enter** to reset its width.

## Read a document

Notes, statement descriptions and experiment scopes support Markdown headings, emphasis, nested lists, tables, quotations and fenced code. Use `$…$` or `\(…\)` for inline mathematics and `$$…$$` or `\[…\]` for displayed equations. The viewer typesets formulas offline. Unsupported expressions remain readable as source. A reference such as `@3` opens its pinned revision when available. Copying a note preserves the original text.

## Trace a result on the map

When you first open **Map** on a proof or a statement with an attempt, it opens in **Proof**. Other records open in **Workspace**. You can switch views at any time.

1. Open **Map → Workspace** to see every record matching the filters, including unlinked work. Hover or focus a card to highlight its links. Arrows point to references. Coral dashes mark stale references. Statement cards and the sidebar show the number of records that depend directly on the statement. Citations and frozen inputs do not affect the count.
2. Select a card and choose **Connections** to see all direct neighbors, even those outside the filter. Open a reference in **Details** or choose **Tested statement** on a counterexample to read the exact revision used. **View latest** returns to the current revision. Earlier experiment results are marked **Archived output**.
3. Select a statement or proof and choose **Proof**. Read downward from definitions and lemmas through the proof to its conclusion. If several attempts target the same statement, use the arrows beside the attempt count to compare them.
4. Select a step to highlight its neighbors. **Read document** opens the revision used by the proof. For a checked proof, look under **Lean verification** for the theorem, replay mode and axioms. Expand **Research** in **Details** to see other references.

The proof map follows references in the theorem Lean replayed. A shared lemma appears once, with a branch to each step that uses it. Unused helpers stay in **Workspace** and **Connections**. Agents need only save and check their proofs as usual.

The objective shows **Proved** or **Refuted** only after fresh Lean certification of the complete original claim or its negation. The map prioritizes that proof. Checked lemmas and conditional results remain visible while the objective is open.

Dashed dependencies show declared inputs when a draft or older check has no trace. A partial trace shows only the references Lean could identify. An earlier check is historical until the proof passes again in the current service. Recertify the root proof to restore its live verdict.

Hover over a card or focus it with the keyboard. Follow the highlighted line from the dot to the arrowhead. In **Workspace** and **Connections**, the arrow points to a reference. In **Proof**, it points from a prerequisite to the step that uses it.

Drag or scroll to pan. Hold **Ctrl** while scrolling to zoom at the pointer. With the map focused, use the arrow keys to pan, **+** and **−** to zoom, and **0** to fit the map.

## Development

The [build script](../../build.rs) compiles the [WinForms host](Propolis.cs) with the .NET Framework 4.x C# compiler. The [launcher](windows.rs) extracts the host and renderer under `%LOCALAPPDATA%\Propolis Workspace\Desktop`. WebView2 serves bundled files locally without an HTTP listener. The [Rust monitor](bridge.rs) sends the workspace list and a read-only index to the window. It loads the selected revision and searches the current investigation on demand.

- Edit the [renderer](../ui/app.js), [document formatting](../ui/content.js), [proof selection](../ui/proof.js), [map](../ui/map.js), [viewport](../ui/viewport.js) and [styles](../ui/style.css) directly. For [controls](../../tools/desktop/controls.jsx) or [typesetting libraries](../../tools/desktop/typeset.js), run `npm ci --ignore-scripts` and `npm run build` in `tools/desktop`. Keep both generated bundles and [notices](../ui/third-party.txt) together.
- Run `node --test 'src/desktop/*.test.mjs'` from the repository root with Node 22.7 or later. Rebuild the Rust executable after changing embedded files.
- Run `propolis ui --project DIR --capture preview.png` with the rebuilt executable to save the first rendered scene and exit.

## Redistributables

The three files in `webview2` come from [Microsoft.Web.WebView2 1.0.2903.40](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.2903.40). The [package](https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/1.0.2903.40/microsoft.web.webview2.1.0.2903.40.nupkg) SHA-256 is `ef128016dd1e51c59178c827ed5b8aa3322c57afa8675d930f8109505542ad74`. The original [Microsoft license](webview2/LICENSE.txt) is included.

| Path inside the package | SHA-256 |
| --- | --- |
| `lib/net462/Microsoft.Web.WebView2.Core.dll` | `88a3b62f45225a811cdb85df6dfd95c2bff9a0e43e3b04f813b125eaca56cc9f` |
| `lib/net462/Microsoft.Web.WebView2.WinForms.dll` | `29fc954c3fde1749817d158f3dd5ebe9efd3b3ce9708d86092fb1e9f023a1cb0` |
| `runtimes/win-x64/native/WebView2Loader.dll` | `462b36fd1be6ca9f7563466a89e57c41ef4a4def3e0a84fa885d203aea4a3aaf` |

For SDK updates, extract the three paths above plus `LICENSE.txt` into `webview2`, verify the Microsoft Authenticode signatures and update the hashes here.
