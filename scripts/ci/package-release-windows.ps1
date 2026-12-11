# Package an already verified portable payload; never rebuild its executable.
$ErrorActionPreference = 'Stop'
$tag = $env:TAG
$sha = $env:PORTABLE_SHA256
if ($tag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+$' -or $sha -notmatch '^[a-fA-F0-9]{64}$') { throw 'Invalid release tag or portable hash' }
$version = (Select-String -LiteralPath src/Cargo.toml -Pattern '^version = "([^"]+)"$' | Select-Object -First 1).Matches[0].Groups[1].Value
if ($tag -ne "v$version") { throw 'Tag differs from workspace version' }
$draft = gh release view $tag --repo $env:GH_REPO --json isDraft --jq .isDraft
if ($LASTEXITCODE -ne 0 -or $draft -ne 'true') { throw 'Only an existing draft release may be packaged' }
$root = Join-Path $env:RUNNER_TEMP "cutsub-package-$env:GITHUB_RUN_ID"
if (Test-Path -LiteralPath $root) { throw 'Fresh package directory already exists' }
New-Item -ItemType Directory -Path $root | Out-Null
$name = "CutSub-$version-windows-x86_64"
$zipName = "$name-portable.zip"
gh release download $tag --repo $env:GH_REPO --pattern $zipName --dir $root
if ($LASTEXITCODE -ne 0) { throw 'Portable download failed' }
$zip = Join-Path $root $zipName
if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $sha) { throw 'Portable digest differs from the verified input' }
$unpacked = Join-Path $root 'payload'
Expand-Archive -LiteralPath $zip -DestinationPath $unpacked
$top = @(Get-ChildItem -LiteralPath $unpacked -Force)
if ($top.Count -ne 1 -or $top[0].Name -ne $name -or -not $top[0].PSIsContainer) { throw 'Unexpected portable archive layout' }
$stage = $top[0].FullName
$marker = Join-Path $stage 'portable'
if (-not (Test-Path -LiteralPath $marker -PathType Container) -or @(Get-ChildItem -LiteralPath $marker -Force).Count) { throw 'Portable marker missing or contains user data' }
# This verified empty marker is the sole difference between the two packages.
Remove-Item -LiteralPath $marker
$payload = @(Get-ChildItem -LiteralPath $stage -Recurse -File | ForEach-Object {
    [pscustomobject]@{path=[IO.Path]::GetRelativePath($stage,$_.FullName); sha256=(Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash}
})
if ($payload.Count -ne 31) { throw 'Unexpected release payload count' }
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (-not (Test-Path -LiteralPath $iscc)) { throw 'Runner Inno Setup compiler is missing' }
& $iscc "/DVersion=$version" '/DArch=x64compatible' '/DSuffix=x86_64' "/DStage=$stage" "/DOut=$root" assets/windows/cutsub.iss
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup compilation failed' }
$setup = Join-Path $root "$name-setup.exe"
if (-not (Test-Path -LiteralPath $setup)) { throw 'Setup executable was not created' }
$uninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{7B1E5C3A-3B9E-4F0B-9C6D-2F1D0C0A0C47}_is1'
foreach ($hive in @('HKCU:','HKLM:')) {
    if (Test-Path -LiteralPath "$hive\$uninstallKey") { throw 'Runner already has CutSub installed; refusing an upgrade test' }
}
$installed = Join-Path $root 'installed'
$group = "CutSub release test $env:GITHUB_RUN_ID"
$process = Start-Process -FilePath $setup -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CURRENTUSER','/NOICONS',"/DIR=$installed",("/GROUP=" + '"' + $group + '"'),"/LOG=$root\install.log") -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "Setup test failed: $($process.ExitCode)" }
if (Test-Path -LiteralPath (Join-Path $installed 'portable')) { throw 'Installer incorrectly enabled portable mode' }
foreach ($file in $payload) {
    $destination = Join-Path $installed $file.path
    if (-not (Test-Path -LiteralPath $destination) -or (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ne $file.sha256) { throw "Installed payload differs: $($file.path)" }
}
$env:APPDATA = Join-Path $root 'test-roaming'
$env:LOCALAPPDATA = Join-Path $root 'test-local'
New-Item -ItemType Directory -Path $env:APPDATA,$env:LOCALAPPDATA -Force | Out-Null
$exe = Join-Path $installed 'cutsub.exe'
foreach ($argument in @('--version','--smoke')) {
    $process = Start-Process -FilePath $exe -ArgumentList $argument -PassThru
    if (-not $process.WaitForExit(180000)) { $process.Kill(); throw "$argument timed out" }
    if ($process.ExitCode -ne 0) { throw "$argument failed: $($process.ExitCode)" }
}
$exeHash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
$process = Start-Process -FilePath (Join-Path $installed 'unins000.exe') -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART') -Wait -PassThru
if ($process.ExitCode -ne 0 -or (Test-Path -LiteralPath $exe)) { throw 'Uninstall test failed' }
$report = Join-Path $root 'windows-setup-verification.json'
[pscustomobject]@{
    tag=$tag; sourceCommit=$env:GITHUB_SHA; portableSha256=$sha.ToLowerInvariant()
    setupFile=(Split-Path -Leaf $setup); setupSha256=(Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash.ToLowerInvariant()
    setupBytes=(Get-Item -LiteralPath $setup).Length; executableSha256=$exeHash.ToLowerInvariant()
    verifiedPayloadFiles=$payload.Count; portableMarkerInstalled=$false
    installationPassed=$true; versionPassed=$true; smokePassed=$true; uninstallationPassed=$true
} | ConvertTo-Json | Set-Content -LiteralPath $report -Encoding utf8
gh release upload $tag $setup $report --repo $env:GH_REPO
if ($LASTEXITCODE -ne 0) { throw 'Verified setup upload failed' }
Get-Content -LiteralPath $report
