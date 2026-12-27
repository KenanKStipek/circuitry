; The installer has the Studio put its electricity in place, and the uninstaller has it taken away
; again: only the Studio knows which one is its own. The Studio looks again at each start, so
; nothing is lost when one of them fails.

!macro NSIS_HOOK_POSTINSTALL
  DetailPrint "Installing electricity"
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --install-electricity' $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    DetailPrint "Removing electricity"
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --remove-electricity' $0
  ${EndIf}
!macroend
