; Moves the running user from the old per-user install (%LOCALAPPDATA%\Imperium) to this
; per-machine one. Included by hooks.nsh and run once the new files are in place, so a failed or
; cancelled install leaves the old copy working.
;
; The old copy removes itself with its own uninstaller, which takes its program files, shortcuts,
; PATH entry and uninstall entry. That folder also holds data\, so nothing here deletes it. The
; uninstaller sits in a folder any program of the user can write to, so it is never run with this
; installer's elevated rights: it is started through the user's shell. Only with UAC off, when the
; user's programs already hold those rights, is it started directly.
;
; Only the account this installer runs as is moved. Other users keep their per-user copies.
; scripts/ci/test-installer-path.ps1 tests this against a built installer.

!include "StrFunc.nsh"
${StrRep}

!define IMPERIUM_OLD_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Imperium"
!define IMPERIUM_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"

Var ImperiumOldDir
Var ImperiumRunDaemon
Var ImperiumRunUpdate
Var ImperiumOldDesktop

; Writes back the login entry `name`, pointing it from the old folder to $INSTDIR. The old
; uninstaller removes the daemon's one.
!macro ImperiumMoveRun name saved
  ${If} ${saved} != ""
    ${StrRep} $R0 "${saved}" "$ImperiumOldDir\" "$INSTDIR\"
    WriteRegStr HKCU "${IMPERIUM_RUN_KEY}" "${name}" "$R0"
  ${EndIf}
!macroend

!macro ImperiumMigrateFromUser
  Push $R0
  Push $R1
  ReadRegStr $ImperiumOldDir HKCU "${IMPERIUM_OLD_KEY}" "InstallLocation"
  ; The entry stores the folder in quotes.
  StrCpy $R0 $ImperiumOldDir 1
  ${If} $R0 == '"'
    StrCpy $ImperiumOldDir $ImperiumOldDir -1 1
  ${EndIf}
  ${If} $ImperiumOldDir == $INSTDIR
    ; Installed over the old folder: only its entry is left, and its uninstaller is replaced.
    DeleteRegKey HKCU "${IMPERIUM_OLD_KEY}"
  ${ElseIf} $ImperiumOldDir != ""
  ${AndIf} ${FileExists} "$ImperiumOldDir\uninstall.exe"
    ReadRegStr $ImperiumRunDaemon HKCU "${IMPERIUM_RUN_KEY}" "Imperium"
    ReadRegStr $ImperiumRunUpdate HKCU "${IMPERIUM_RUN_KEY}" "Imperium update check"
    SetShellVarContext current
    StrCpy $ImperiumOldDesktop ""
    ${If} ${FileExists} "$DESKTOP\Imperium.lnk"
      StrCpy $ImperiumOldDesktop "1"
    ${EndIf}
    SetShellVarContext all

    ; A running `imperium mcp-serve` would keep the old imperium.exe from being removed.
    nsExec::Exec 'taskkill /F /T /IM imperium.exe'

    ClearErrors
    ReadRegDWORD $R0 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" "EnableLUA"
    ${IfNot} ${Errors}
    ${AndIf} $R0 = 0
      Exec '"$ImperiumOldDir\uninstall.exe" /S'
    ${Else}
      ; The plugin may leave a result on the stack: drop whatever is above the mark.
      Push "imperium-mark"
      nsis_tauri_utils::RunAsUser "$ImperiumOldDir\uninstall.exe" "/S"
      ${Do}
        Pop $R0
      ${LoopUntil} $R0 == "imperium-mark"
    ${EndIf}

    ; The uninstaller continues in a copy of itself, so wait for its entry to go (2 minutes).
    StrCpy $R1 0
    ${Do}
      ClearErrors
      ReadRegStr $R0 HKCU "${IMPERIUM_OLD_KEY}" "UninstallString"
      ${If} ${Errors}
        ${Break}
      ${EndIf}
      Sleep 500
      IntOp $R1 $R1 + 1
    ${LoopUntil} $R1 >= 240

    ${If} $R1 >= 240
      MessageBox MB_OK|MB_ICONEXCLAMATION "Imperium is installed for this computer, but your earlier copy in $ImperiumOldDir could not be removed. Remove it in Windows Settings, under Apps." /SD IDOK
    ${Else}
      ; Its last registry writes follow the entry's removal.
      Sleep 2000
      !insertmacro ImperiumMoveRun "Imperium" $ImperiumRunDaemon
      !insertmacro ImperiumMoveRun "Imperium update check" $ImperiumRunUpdate
      ; An update creates no shortcuts of its own, and the old ones are gone now.
      ${IfNot} ${FileExists} "$SMPROGRAMS\Imperium.lnk"
        CreateShortcut "$SMPROGRAMS\Imperium.lnk" "$INSTDIR\imperium-desktop.exe"
        !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\Imperium.lnk"
      ${EndIf}
      ${If} $ImperiumOldDesktop == "1"
      ${AndIfNot} ${FileExists} "$DESKTOP\Imperium.lnk"
        CreateShortcut "$DESKTOP\Imperium.lnk" "$INSTDIR\imperium-desktop.exe"
        !insertmacro SetLnkAppUserModelId "$DESKTOP\Imperium.lnk"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  Pop $R1
  Pop $R0
!macroend
