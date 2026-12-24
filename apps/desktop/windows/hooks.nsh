; The setup and the uninstaller end a running app by force. While Quell runs, its microphone is the
; default one of Windows, and would stay it: no app would hear the person any more. So Quell is asked
; to end by itself first. That returns when the usual microphone is the default again.

!macro END_QUELL
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    ; It gives up by itself after 20 seconds. An app from before 0.2.0 does not know what it is
    ; asked and simply runs, so there is a limit for that as well.
    nsExec::Exec /TIMEOUT=30000 '"$INSTDIR\${MAINBINARYNAME}.exe" --quit'
    Pop $0
    ; All that is left for it to do is to disappear.
    Sleep 1000
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro END_QUELL
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro END_QUELL
!macroend
