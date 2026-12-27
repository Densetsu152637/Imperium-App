; NSIS installer hooks. The app starts the bundled imperium-core and leaves it running, so stop it
; before files are replaced or removed; the app starts the new one on its next launch. Installs
; from before the rename ran it as imperiumd.exe, so stop that too.
;
; An update installs over the old version, which would leave behind whatever the old version
; shipped and the new one does not (a removed mod, a mod's old build files, the renamed daemon).
; So the bundled folders are replaced whole and the old daemon binary is removed. The user's
; settings (%APPDATA%\Imperium\config) and data (%LOCALAPPDATA%\Imperium\data) are not touched.
;
; The installer is per machine (Program Files), so an ordinary user cannot write the programs.
; migrate.nsh removes the running user's earlier per-user copy.
;
; Every shipped binary (the sidecars in tauri.conf's externalBin: imperium-core, imperium,
; imperium-script) must be replaced. A process the app does not own can hold one open: an MCP
; client runs `imperium mcp-serve` from this folder. Windows will not overwrite a running
; executable but lets it be renamed, so over an existing install every shipped binary is first
; renamed aside (<name>.exe.stale, or .stale1 and so on; all or none) and the installer writes the
; new files under the old names. The running process keeps its renamed copy until it exits, so MCP
; clients must reconnect after an update; the stale copies are deleted once the files are freed,
; at the next install, at uninstall or on reboot. scripts/ci/check-nsis-hooks.sh
; fails CI when a shipped binary is missing from this list.

!include "${__FILEDIR__}\path.nsh"
!include "${__FILEDIR__}\migrate.nsh"

; Where each sidecar was renamed to: the suffix after ".stale" ("" for the plain name), or "!" when
; it was not moved.
Var ImperiumAside0
Var ImperiumAside1
Var ImperiumAside2

; Renames $INSTDIR\<name>.exe to the first free <name>.exe.stale, .stale1, ... (an earlier copy
; may still be held by a client) and records the suffix in <var>. Sets the error flag when the file
; is there and cannot be moved. Nothing is deleted here, so a failed update can be rolled back.
!macro ImperiumAside name var
  StrCpy ${var} "!"
  ${If} ${FileExists} "$INSTDIR\${name}.exe"
    StrCpy $R0 ""
    StrCpy $R1 0
    ${Do}
      ${IfNot} ${FileExists} "$INSTDIR\${name}.exe.stale$R0"
        ClearErrors
        Rename "$INSTDIR\${name}.exe" "$INSTDIR\${name}.exe.stale$R0"
        ${IfNot} ${Errors}
          StrCpy ${var} $R0
          ${Break}
        ${EndIf}
      ${EndIf}
      IntOp $R1 $R1 + 1
      ${If} $R1 > 20
        ${Break}
      ${EndIf}
      StrCpy $R0 $R1
    ${Loop}
    ${If} ${var} == "!"
      StrCpy $R2 "${name}.exe"
    ${EndIf}
  ${EndIf}
!macroend

; Puts a sidecar renamed aside by ImperiumAside back under its own name.
!macro ImperiumUndo name var
  ${If} ${var} != "!"
    Rename "$INSTDIR\${name}.exe.stale${var}" "$INSTDIR\${name}.exe"
  ${EndIf}
!macroend

; Moves every shipped sidecar aside, or none: when one cannot be moved (a running program holds it
; and an earlier stale copy blocks the rename), the ones already moved are put back, so the app
; is not left without its daemon, and the install aborts with a message.
!macro ImperiumFreeAll
  Push $R0
  Push $R1
  Push $R2
  StrCpy $R2 ""
  ; Not moved yet: a call skipped after an earlier failure must not look moved to the rollback.
  StrCpy $ImperiumAside0 "!"
  StrCpy $ImperiumAside1 "!"
  StrCpy $ImperiumAside2 "!"
  !insertmacro ImperiumAside "imperium-core" $ImperiumAside0
  ${If} $R2 == ""
    !insertmacro ImperiumAside "imperium" $ImperiumAside1
  ${EndIf}
  ${If} $R2 == ""
    !insertmacro ImperiumAside "imperium-script" $ImperiumAside2
  ${EndIf}
  ${If} $R2 != ""
    !insertmacro ImperiumUndo "imperium-script" $ImperiumAside2
    !insertmacro ImperiumUndo "imperium" $ImperiumAside1
    !insertmacro ImperiumUndo "imperium-core" $ImperiumAside0
    MessageBox MB_OK|MB_ICONSTOP "$R2 is in use and cannot be replaced. Close programs running it (MCP clients, terminals) and run the update again." /SD IDOK
    Abort "$R2 could not be replaced"
  ${EndIf}
  Pop $R2
  Pop $R1
  Pop $R0
!macroend

; Verifies the install wrote a new $INSTDIR\<name>.exe (the old one was removed or renamed away
; before the files were copied, so a file here is the new build) and warns when a running
; process still holds a renamed copy of the old one.
!macro ImperiumVerifyBinary name
  ${IfNot} ${FileExists} "$INSTDIR\${name}.exe"
    MessageBox MB_OK|MB_ICONSTOP "The update did not install ${name}.exe." /SD IDOK
    SetErrors
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\${name}.exe.stale*"
    MessageBox MB_OK|MB_ICONEXCLAMATION "${name}.exe was running during the update. The new version is installed, but programs still running the old one (such as MCP clients) must be restarted or reconnected." /SD IDOK
  ${EndIf}
!macroend

; Removes renamed-aside copies left by earlier updates (those still running stay for a reboot).
!macro ImperiumDeleteStale
  Delete /REBOOTOK "$INSTDIR\*.exe.stale*"
!macroend

!macro NSIS_HOOK_PREINSTALL
  nsExec::Exec 'taskkill /F /T /IM imperium-core.exe'
  nsExec::Exec 'taskkill /F /T /IM imperium-script.exe'
  nsExec::Exec 'taskkill /F /T /IM imperiumd.exe'
  ; Only over an existing Imperium install, so a folder shared with other things is left alone.
  ${If} ${FileExists} "$INSTDIR\imperium-desktop.exe"
    !insertmacro ImperiumFreeAll
    !insertmacro ImperiumDeleteStale
    RMDir /r "$INSTDIR\mods"
    RMDir /r "$INSTDIR\pets"
    RMDir /r "$INSTDIR\policy"
    Delete "$INSTDIR\imperiumd.exe"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ClearErrors
  !insertmacro ImperiumVerifyBinary "imperium-core"
  !insertmacro ImperiumVerifyBinary "imperium"
  !insertmacro ImperiumVerifyBinary "imperium-script"
  ; Before the PATH step: the old uninstaller takes off the PATH entry it recorded.
  ${IfNot} ${Errors}
    !insertmacro ImperiumMigrateFromUser
  ${EndIf}
  !insertmacro ImperiumPathAdd
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro ImperiumDeleteStale
  nsExec::Exec 'taskkill /F /T /IM imperium-script.exe'
  nsExec::Exec 'taskkill /F /T /IM imperium-core.exe'
  nsExec::Exec 'taskkill /F /T /IM imperiumd.exe'
  !insertmacro ImperiumPathRemove
!macroend
