Option Explicit
Dim shell, files, folder, quoted, code, command, viewer, library
Set shell = CreateObject("WScript.Shell")
Set files = CreateObject("Scripting.FileSystemObject")
folder = files.GetParentFolderName(WScript.ScriptFullName)
shell.CurrentDirectory = folder
quoted = Chr(34)
viewer = folder & "\target\release\propolis-desktop.exe"
library = files.BuildPath(files.GetParentFolderName(folder), "research")
If files.FileExists(viewer) Then
  command = quoted & viewer & quoted
Else
  command = "cargo run --quiet --locked --release --bin propolis-desktop --"
End If
If files.FolderExists(library) Then command = command & " --library " & quoted & library & quoted
On Error Resume Next
code = shell.Run(command, 0, True)
If Err.Number <> 0 Or code <> 0 Then
  MsgBox "Propolis could not start. Run " & command & " in " & folder & " for details.", 48, "Propolis"
End If
