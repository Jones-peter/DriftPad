!macro NSIS_HOOK_POSTINSTALL
  ; Register inbound Windows Firewall rule for Driftpad QUIC (UDP 24800) and LAN Discovery Beacon (UDP 24801).
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="Driftpad QUIC (UDP 24800)"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="Driftpad LAN (UDP 24800-24801)"'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="Driftpad LAN (UDP 24800-24801)" dir=in action=allow protocol=UDP localport=24800-24801 profile=private,domain'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Clean up the Windows Firewall rule on uninstall.
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="Driftpad QUIC (UDP 24800)"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="Driftpad LAN (UDP 24800-24801)"'
!macroend
