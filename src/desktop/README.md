# Windows desktop

Follow an investigation while agents work. The read-only viewer ships in `propolis.exe` for Windows x64. Only the viewer needs the Microsoft Edge WebView2 Runtime.

Double-click `propolis.exe` and press **Ctrl+O** to choose a workspace, or open a project directly. Replace `DIR` with the directory the agent used.

```powershell
propolis ui --project DIR
```

Use `propolis ui --library DIR` to discover projects up to two levels below a trusted directory. **Watching workspace** means the viewer reads committed updates directly from disk. Earlier Lean checks remain historical in this mode. In-memory sessions have no database to watch.

## Navigate an investigation

Start at **Objective**. Choose **Work areas** to see each approach and its handoff, or **Agents** to group records by the author of the current revision. Filter by area, type or agent. The switch beside **Document** and **Map** pauses updates in this window while agents keep working.

| Shortcut | Action |
| --- | --- |
| Ctrl+O | Refresh the workspace list and switch investigations |
| Ctrl+K or / | Search all records, including source and output |
| Alt+Left / Alt+Right | Go back or forward, restoring reading positions |
| Ctrl+B / Ctrl+J | Toggle the sidebar or Details pane |
| Esc | Go back in a menu or close it |

Drag a divider to resize a pane or focus it and use the left and right arrow keys. Double-click or press **Enter** to reset its width.

## Trace a result on the map

1. Open **Map → Workspace** to see every record matching the filters, including unlinked work. Hover or focus a card to highlight its links. Arrows point to references. Coral dashes mark stale references.
2. Select a card and choose **Connections** to see all direct neighbors, even those outside the filter. Select a neighbor to follow the next link.
3. Choose **Read document** to inspect the evidence. For a checked proof, read its status and look under **Lean verification** for the theorem, replay mode and axioms.

Drag or scroll to pan. Hold **Ctrl** while scrolling to zoom at the pointer. With the map focused, use the arrow keys to pan, **+** and **−** to zoom, and **0** to fit the map.

## Development

The [build script](../../build.rs) compiles the [WinForms host](Propolis.cs) with the .NET Framework 4.x C# compiler. The [launcher](windows.rs) extracts the host and renderer under `%LOCALAPPDATA%\Propolis Workspace\Desktop`. WebView2 serves bundled files locally without an HTTP listener. The [Rust monitor](bridge.rs) sends the workspace list and read-only snapshots to the window.

- Edit the [renderer](../ui/app.js), [map](../ui/map.js), [viewport](../ui/viewport.js) and [styles](../ui/style.css) directly. For [controls](../../tools/desktop/controls.jsx), run `npm ci --ignore-scripts` and `npm run build` in `tools/desktop`. Keep the [generated bundle](../ui/controls.js) and [notices](../ui/third-party.txt) together.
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
