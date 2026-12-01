Set-Location 'C:\Users\User\Pictures\Real-Cli'
$fail = 0
$t = cargo test 2>&1 | ForEach-Object { "$_" }
if ($LASTEXITCODE) { $fail = 1 }
$t | Where-Object { $_ -match '^test result|FAILED|panicked|^warning|^error' } | ForEach-Object { 'test: ' + $_ }
$c = cargo clippy --all-targets --message-format short 2>&1 | ForEach-Object { "$_" }
if ($LASTEXITCODE) { $fail = 1 }
$w = @($c | Where-Object { $_ -match '^src\.+?: (warning|error)' })
'clippy: ' + $w.Count + ' avisos'
$w | Select-Object -First 15
$b = cargo build --release 2>&1 | ForEach-Object { "$_" }
if ($LASTEXITCODE) {
    $fail = 1
    $b | Where-Object { $_ -match '^error|^warning' } | Select-Object -First 15
} else {
    'release: target\release\real.exe ' + (Get-Item 'target\release\real.exe').LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss')
}
exit $fail
