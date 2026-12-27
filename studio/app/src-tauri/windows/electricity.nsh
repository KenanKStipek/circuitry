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
  ${If} $ElectricityIsLeft <> 0
  ${AndIf} $PassiveMode <> 1
    MessageBox MB_OK|MB_ICONINFORMATION "A part of electricity is left. If it is still running a document, Windows removes it when you sign in next." /SD IDOK
  ${EndIf}
!macroend
