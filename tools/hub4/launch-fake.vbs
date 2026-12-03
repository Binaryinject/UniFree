Option Explicit
' UniFree - launch fake-client.mjs with no console window (0 = hidden, False = don't wait)
' Uses a code-signed copy of node.exe: the Unity Editor runs WinVerifyTrust on the
' licensing client process and logs "Code 10 ... failed validation; ignoring" for
' unsigned hosts.
Dim sh, fso, base, exe, cmd
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
base = fso.GetParentFolderName(WScript.ScriptFullName)
exe = base & "\node-signed.exe"
If Not fso.FileExists(exe) Then exe = "node.exe"
cmd = """" & exe & """ """ & base & "\fake-client.mjs"""
sh.Run cmd, 0, False
