' Silent launcher for Kimi Quota Pet (Rust). Kept ASCII-only.
Option Explicit
Dim fso, shell, here, exePath
Set fso = CreateObject("Scripting.FileSystemObject")
Set shell = CreateObject("WScript.Shell")
here = fso.GetParentFolderName(WScript.ScriptFullName)
exePath = fso.BuildPath(here, "kimi-quota-pet.exe")
If Not fso.FileExists(exePath) Then
    MsgBox "kimi-quota-pet.exe is missing next to this launcher.", 16, "Kimi Quota Pet (Rust)"
    WScript.Quit 1
End If
shell.CurrentDirectory = here
shell.Run """" & exePath & """", 1, False
