# est_minutes=35 needs=clean-install platform=windows scope=platform-specific
# The shipped Windows installer does not register all five eligible SCM services.
# Until it does, service-manager fixtures cannot stand in for the installed proof.
if ($env:RUN_ISSUE -cne '4940' -or $env:RUN_PLATFORM -cne 'windows' -or
    $env:RUN_HEAD -cnotmatch '^[0-9a-f]{40}$') {
    Write-Output "RUN-RESULT issue=4940 result=FAIL platform=windows head=$env:RUN_HEAD needs=clean-install"
    exit 1
}
Write-Output 'BLOCKED issue=4940 needs=shipped node with all five watchdog-managed SCM services'
exit 75
