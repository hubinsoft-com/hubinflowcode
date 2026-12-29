; Windows 설치 파일(NSIS) 훅: 실행 중인 데몬을 끝내고, 탐색기 우클릭 메뉴를 등록·해제한다

; 데몬(hfc.exe)이 떠 있으면 파일이 잠겨 덮어쓰거나 지울 수 없다 → 먼저 끝낸다
!macro HFC_STOP_DAEMON
  Push $0
  nsExec::Exec '"$INSTDIR\hfc.exe" daemon stop'
  Pop $0
  Sleep 1000
  nsExec::Exec 'taskkill /F /T /IM hfc.exe'
  Pop $0
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro HFC_STOP_DAEMON
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro HFC_STOP_DAEMON
!macroend

; 폴더, 그리고 폴더 안 빈 곳을 우클릭했을 때 "HubInFlowCode에서 열기"
!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "Software\Classes\Directory\shell\HubInFlowCode" "" "HubInFlowCode에서 열기"
  WriteRegStr HKCU "Software\Classes\Directory\shell\HubInFlowCode" "Icon" "$INSTDIR\hfc-desktop.exe"
  WriteRegStr HKCU "Software\Classes\Directory\shell\HubInFlowCode\command" "" '"$INSTDIR\hfc-desktop.exe" open "%V"'
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\HubInFlowCode" "" "HubInFlowCode에서 열기"
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\HubInFlowCode" "Icon" "$INSTDIR\hfc-desktop.exe"
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\HubInFlowCode\command" "" '"$INSTDIR\hfc-desktop.exe" open "%V"'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\Classes\Directory\shell\HubInFlowCode"
  DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\HubInFlowCode"
!macroend
