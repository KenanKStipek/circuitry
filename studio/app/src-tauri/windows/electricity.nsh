; The installer has the Studio put its electricity in place, and the uninstaller has it taken away
; again: only the Studio knows which one is its own. The Studio looks again at each start, so
; nothing is lost when the installer's part fails. Nobody looks again after the uninstaller, so it
; says when something is left.

Var ElectricityIsLeft

!macro NSIS_HOOK_POSTINSTALL
  DetailPrint "Installing electricity"
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --install-electricity' $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  StrCpy $ElectricityIsLeft 0
  ${If} $UpdateMode <> 1
    DetailPrint "Removing electricity"
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --remove-electricity' $ElectricityIsLeft
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; The uninstaller closes a Studio that is open, and is here a moment later. The window's browser takes
  ; longer to end, and keeps the app's data until then. This is the folder that the uninstaller has just
  ; tried to delete, if it was asked to.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ${For} $0 1 20
      ${IfNot} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\*.*"
        ${ExitFor}
      ${EndIf}
      Sleep 500
      RmDir /r "$LOCALAPPDATA\${BUNDLEID}"
    ${Next}
  ${EndIf}
  ${If} $ElectricityIsLeft <> 0
  ${AndIf} $PassiveMode <> 1
    MessageBox MB_OK|MB_ICONINFORMATION "A part of electricity is left. If it is still running a document, Windows removes it when you sign in next." /SD IDOK
  ${EndIf}
!macroend
