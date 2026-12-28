# Makes a release in target\dist\<version>: installer, zip, and the signed latest.json that the
# app looks for. Works in Windows PowerShell 5.1 and in PowerShell 7.
#
#   scripts\release.ps1 -Version 0.1.0 -Notes 'What is new' -Key <the secret key>
#
# The path of the secret key can stand in the environment variable BLINKSAVE_KEY instead.
# It uploads only with -Publish. A trial can take a program that is built already (-Exe) and
# another public key (-PublicKey); what comes out of a trial cannot be published.
#
# A plain `cargo build --release` leaves the builder's home folder in the program (in panic
# messages) and needs the Visual C++ runtime. This one does not.
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [string]$Notes = '',
    [string]$Exe,
    [string]$Key = $env:BLINKSAVE_KEY,
    [string]$PublicKey,
    [string]$Out,
    [switch]$Publish
)

$ErrorActionPreference = 'Stop'
if ($Publish -and ($Exe -or $PublicKey)) {
    throw 'A trial cannot be published: leave out -Exe and -PublicKey.'
}
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root 'target\dist'
if (-not $Out) { $Out = Join-Path $dist $Version }
$userHome = [Environment]::GetFolderPath('UserProfile')
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $userHome '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $userHome '.rustup' }

function Find-Program([string[]]$Places, [string]$Advice) {
    $found = $Places | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $found) { throw $Advice }
    $found
}

# Everything that can be missing is looked for before the long build.
if (-not $Key) { throw 'Name the secret key with -Key or in the environment variable BLINKSAVE_KEY.' }
if (-not (Test-Path -LiteralPath $Key)) { throw "The secret key is not there: $Key" }
$Key = (Resolve-Path -LiteralPath $Key).ProviderPath
if (-not $PublicKey) { $PublicKey = Join-Path $root 'crates\engine\keys\update.pub' }
$rsign = Find-Program (Join-Path $cargoHome 'bin\rsign.exe') `
    'rsign is missing: cargo install rsign2 --version 0.7.0 --locked'
$iscc = Find-Program @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) 'Inno Setup 6 is missing: https://jrsoftware.org/isdl.php'
$papers = 'LICENSE-MIT', 'LICENSE-APACHE', 'crates\app\assets\THIRD-PARTY.txt' |
    ForEach-Object { Find-Program (Join-Path $root $_) "$_ is missing" }

if ($Publish) {
    if (git -C $root status --porcelain) { throw 'Commit everything first.' }
    $commit = git -C $root rev-parse HEAD
    git -C $root fetch --quiet origin
    if (-not (git -C $root branch --remotes --contains $commit)) { throw 'Push the commit first.' }
}

if (-not $Exe) {
    $found = Select-String -LiteralPath (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.+)"'
    $present = $found[0].Matches[0].Groups[1].Value
    if ($present -ne $Version) { throw "Cargo.toml says version $present." }

    # The program shows the licences of what is inside of it.
    & (Join-Path $PSScriptRoot 'licences.ps1')
    git -C $root diff --quiet HEAD -- crates/app/assets/THIRD-PARTY.txt
    if ($LASTEXITCODE -ne 0) { throw 'THIRD-PARTY.txt was out of date and is new now. Commit it and run this again.' }

    $Exe = Join-Path $dist 'release\blinksave.exe'
    $cargo = Find-Program (Join-Path $cargoHome 'bin\cargo.exe') 'cargo is missing: https://rustup.rs'
    # The last matching rule wins, so the general one comes first.
    $flags = @(
        "--remap-path-prefix=$userHome=home",
        "--remap-path-prefix=$rustupHome=rustup",
        "--remap-path-prefix=$cargoHome=cargo",
        "--remap-path-prefix=$root=blinksave",
        '-Ctarget-feature=+crt-static',
        # Its DLLs come from System32 only, never from the folder of the program.
        '-Clink-arg=/DEPENDENTLOADFLAG:0x800'
    )
    $before = $env:CARGO_ENCODED_RUSTFLAGS, $env:CARGO_TARGET_DIR
    Push-Location -LiteralPath $root
    try {
        # This form allows spaces in the paths.
        $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
        $env:CARGO_TARGET_DIR = $dist
        & $cargo build --release --locked -p blinksave
        if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
    }
    finally {
        $env:CARGO_ENCODED_RUSTFLAGS, $env:CARGO_TARGET_DIR = $before
        Pop-Location
    }

    # Nothing of the builder's home folder may be left, in either slash form and in either text
    # encoding.
    $latin = [Text.Encoding]::GetEncoding(28591)
    $content = $latin.GetString([IO.File]::ReadAllBytes($Exe))
    foreach ($path in $userHome, $userHome.Replace('\', '/')) {
        foreach ($encoding in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode) {
            $needle = $latin.GetString($encoding.GetBytes($path))
            if ($content.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                throw 'The program holds the path of your home folder.'
            }
        }
    }
}

New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path -LiteralPath $Out).ProviderPath
# The app looks for this name in the zip.
$program = Join-Path $Out 'blinksave.exe'
Copy-Item -LiteralPath $Exe -Destination $program -Force

& $iscc /Q "/DVersion=$Version" "/DExe=$program" "/DOut=$Out" (Join-Path $root 'installer\blinksave.iss')
if ($LASTEXITCODE -ne 0) { throw 'The installer was not built.' }

$zip = Join-Path $Out 'blinksave-x64.zip'
Compress-Archive -Force -DestinationPath $zip -LiteralPath (@($program) + $papers)

$manifest = [ordered]@{
    version = $Version
    date    = [DateTime]::UtcNow.ToString('yyyy-MM-dd')
    notes   = $Notes
    asset   = 'blinksave-x64.zip'
    size    = (Get-Item -LiteralPath $zip).Length
    sha256  = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
}
# Without the byte order mark, which JSON readers refuse.
$text = ($manifest | ConvertTo-Json) + "`n"
[IO.File]::WriteAllText((Join-Path $Out 'latest.json'), $text, (New-Object Text.UTF8Encoding $false))

# Inside the folder, so that no path gets into the signature file.
Push-Location -LiteralPath $Out
try {
    Remove-Item 'latest.json.minisig' -ErrorAction Ignore
    & $rsign sign -W -s $Key -x latest.json.minisig -t "blinksave $Version" latest.json
    if ($LASTEXITCODE -ne 0) { throw 'latest.json was not signed.' }
    & $rsign verify -p $PublicKey -x latest.json.minisig latest.json
    if ($LASTEXITCODE -ne 0) { throw 'The signature does not fit the public key of the app.' }
}
finally { Pop-Location }

$files = 'Blinksave-Setup.exe', 'blinksave-x64.zip', 'latest.json', 'latest.json.minisig' |
    ForEach-Object { Join-Path $Out $_ }
Get-Item -LiteralPath $files | ForEach-Object { '{0}: {1:N1} MB' -f $_.FullName, ($_.Length / 1MB) }

if ($Publish) {
    $text = Join-Path $Out 'notes.txt'
    [IO.File]::WriteAllText($text, $Notes, (New-Object Text.UTF8Encoding $false))
    # GitHub shows the release only when all files are there.
    gh release create "v$Version" --repo pul2es/blinksave --target $commit --title "Blinksave $Version" `
        --notes-file $text @files
    if ($LASTEXITCODE -ne 0) { throw 'The release was not uploaded.' }
}
