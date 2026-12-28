# Windows desktop host

Run `propolis ui --project DIR` or open `Propolis.vbs` from the checkout. The shortcut uses the independent `propolis-desktop` executable and the neighboring `research` folder. Build just the viewer with `cargo build --locked --release --bin propolis-desktop`. This leaves the agent executable in place. If the viewer is missing, the launcher builds it with Cargo.

The [Rust launcher](../desktop/windows.rs) bundles the WinForms host, renderer, icon, WebView2 libraries and licenses in the Propolis executable. It compiles `Propolis.cs` with the built-in Windows .NET Framework 4.x compiler on first use. The executable and its private dependencies live under `%LOCALAPPDATA%\Propolis Workspace\Desktop\<build hash>`. Later launches check the cached files and reuse the executable. Launching the desktop requires no Node installation.

The window embeds the installed Microsoft Edge WebView2 runtime. It maps the bundled interface to a reserved virtual hostname inside the process. There is no HTTP listener. Only messages from the local top-level page are forwarded. Closing the input pipe closes the window. WebView2 stores the profile under `%LOCALAPPDATA%\Propolis Workspace\WebView2`.

The [Rust monitor](../desktop.rs) sends read-only snapshots to the host over a JSON line stream. The renderer can select an investigation, pause, resume or refresh its catalog. It cannot submit edits or jobs. The monitor resolves opaque selection IDs against a local catalog, ignores late snapshots from previous selections and preserves the selected investigation across updates.

Use `propolis-desktop --library DIR` to discover databases in a trusted directory, its immediate projects and one level of project groups. The viewer prefers the local project, then a single live investigation, then the most recently updated research workspace if no service is available. **Ctrl+O** refreshes the list. “Watching workspace” means the viewer follows committed updates directly without starting a service. Prior Lean checks remain historical until a live service can confirm them. In-memory sessions have no shared database to watch.

To check a live render, run `propolis ui --project DIR --capture preview.png`. A hidden window saves a PNG once the renderer reports that its first scene has painted and exits. To run the renderer unit tests with Node 22.7 or newer, use `node --test 'src/desktop/*.test.mjs'` in the checkout.

The compiler embeds `Propolis.ico` as the Windows application icon. It contains the transparent [Propolis mark](../ui/mark.svg) at 11 sizes from 16 to 256 pixels. The icon is part of the host cache key. The window uses the executable icon at startup with the Windows application ID `Propolis.Workspace.Desktop`.

## Desktop controls

The toolbar, selection, menus, settings and map controls share one dark [Moerat Liquid Glass](https://moerat.dev/liquid-glass/switch) scene. Document / Map, Work areas / Agents and Workspace / Connections use the same segmented control and amber lens. The switch beside Document / Map follows workspace updates when on and pauses the display when off. The agent keeps working in either state.

File and navigation selections use a Moerat spring to reveal amber glass in place behind the selected label. Grouped tools share a moving highlight. Popup items fade individually. Buttons use the library's press response and glass panes spring from their trigger. The desktop respects the system's reduced motion preference.

Drag either divider to resize its sidebar. Double-click to reset it. Keyboard users can focus a divider, adjust with the arrow keys and press Enter to reset it. Widths are saved locally.

Use Alt+Left and Alt+Right to revisit documents and restore reading positions. Ctrl+K searches the whole workspace, including source and output. Ctrl+O switches investigations.

The sidebar, Objective page and Workspace map share the same grouping. **Work areas** groups named lines of inquiry, with handoffs and approaches first. Records without an area fall into sections by role. **Agents** groups records by the author of each current revision. Use the filter to narrow by area, type or contributor. The details pane lists contributors, connections, running work and records needing attention.

## Reading the map

**Workspace** shows every matching record, including disconnected work. Arrows point to references. A statement points to the attempts on it. Coral dashes flag stale references. Hover or focus a card to trace direct connections. Selecting it updates Details and keeps the map open.

**Connections** shows all direct neighbors of the selection, including those outside the current filter. A card can have several relationships or be part of a cycle. Select a neighbor to move along a path. **Read document** opens the selected record. The verification record in the document gives the exact proof result. A link alone says nothing about validity.

Drag, scroll or use arrow keys to pan. Ctrl+wheel zooms around the pointer. With the map focused, use + and − to zoom or 0 to fit the entire view. Back and Forward revisit selections and map modes.

The [control source](../../tools/desktop/controls.jsx) and [motion helpers](../../tools/desktop/motion.js) live in `tools/desktop`. Run `npm ci --ignore-scripts` and `npm run build` in that directory after editing the controls. Keep the generated [bundle](../ui/controls.js) and [licenses](../ui/third-party.txt) together. The [renderer](../ui/app.js), [map](../ui/map.js), [viewport](../ui/viewport.js) and [styles](../ui/style.css) are maintained directly in `src/ui`. Rebuild the Rust binaries after changing any embedded files.

## Redistributables

The three files in `webview2` come from [Microsoft.Web.WebView2 1.0.2903.40](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.2903.40). The [package](https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/1.0.2903.40/microsoft.web.webview2.1.0.2903.40.nupkg) SHA-256 is `ef128016dd1e51c59178c827ed5b8aa3322c57afa8675d930f8109505542ad74`. The original [Microsoft license](webview2/LICENSE.txt) is included.

| Path inside the package | SHA-256 |
| --- | --- |
| `lib/net462/Microsoft.Web.WebView2.Core.dll` | `88a3b62f45225a811cdb85df6dfd95c2bff9a0e43e3b04f813b125eaca56cc9f` |
| `lib/net462/Microsoft.Web.WebView2.WinForms.dll` | `29fc954c3fde1749817d158f3dd5ebe9efd3b3ce9708d86092fb1e9f023a1cb0` |
| `runtimes/win-x64/native/WebView2Loader.dll` | `462b36fd1be6ca9f7563466a89e57c41ef4a4def3e0a84fa885d203aea4a3aaf` |

For SDK updates, extract the three paths above plus `LICENSE.txt` into `webview2`, verify the Microsoft Authenticode signatures and update the hashes here.
