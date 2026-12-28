# Writes crates\app\assets\THIRD-PARTY.txt: the licences of everything that is
# inside the program. Run it after each change of Cargo.lock.
# Needs `cargo install cargo-about --locked`. Windows PowerShell 5.1.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$app = Join-Path $root 'crates\app'
$assets = Join-Path $app 'assets'
$target = Join-Path $assets 'THIRD-PARTY.txt'
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:Path = (Join-Path $cargoHome 'bin') + ';' + $env:Path
$utf8 = New-Object Text.UTF8Encoding($false)
# The window begins a new part after such a line, with the next line as its title.
$line = '-' * 80

function Read-Text($path) { [IO.File]::ReadAllText($path, $utf8).Trim("`r", "`n") }

$part = [IO.Path]::GetTempFileName()
Push-Location $root
try {
    # Fails when a crate has a licence that about.toml does not list.
    cargo about generate --locked --fail -m crates/app/Cargo.toml -o $part about.hbs
    if ($LASTEXITCODE -ne 0) { throw 'cargo about failed.' }
    $crates = Read-Text $part
    # A crate without a licence file gets the general text, which has blanks.
    $crates = $crates -replace '(?m)^Copyright \(c\) <year> <[^>\r\n]+>\.?', 'Copyright (c) the authors of the packages named above'

    [Console]::OutputEncoding = $utf8
    $json = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $found = [regex]::Match(($json -join ''), '"manifest_path":"([^"]*gpui-kit-assets[^"]*Cargo\.toml)"')
    if (-not $found.Success) { throw 'gpui-kit-assets is missing.' }
    $lucide = Join-Path (Split-Path -Parent $found.Groups[1].Value.Replace('\\', '\')) 'LICENSE-LUCIDE'
}
finally {
    Pop-Location
    Remove-Item $part -ErrorAction SilentlyContinue
}

$parts = @(
    'Blinksave contains the work of others. The rest of this file names it and gives its licences.',
    '',
    $line,
    'gpui-markdown-editor 0.3.0 - https://github.com/taulit/gpui-markdown-editor',
    'Four small files of Blinksave come from a changed copy of it. Apache License 2.0:',
    '',
    (Read-Text (Join-Path $app 'LICENSE-gpui-markdown-editor')),
    '',
    $line,
    'Commissioner, the typeface - SIL Open Font License 1.1',
    '',
    (Read-Text (Join-Path $assets 'fonts\LICENSE-COMMISSIONER.txt')),
    '',
    $line,
    'Phosphor Icons - https://github.com/phosphor-icons/core',
    '',
    (Read-Text (Join-Path $assets 'icons\LICENSE-PHOSPHOR.txt')),
    '',
    $line,
    'Lucide, icons that come with gpui-component - https://github.com/lucide-icons/lucide',
    '',
    (Read-Text $lucide),
    '',
    $line,
    'The Rust standard library - https://github.com/rust-lang/rust',
    'Copyright (c) The Rust Project Contributors. MIT OR Apache-2.0; the texts of both',
    'licences are in this file.',
    '',
    $crates
)
# One kind of line end, and no spaces at the ends of lines.
$text = ($parts -join "`n") -replace "`r`n?", "`n" -replace '[ \t]+(?=\n)', ''
# Some copyright lines give the e-mail addresses of the authors. The commit hook of this
# repository refuses all addresses, and the licences ask for the names only, so the addresses
# are left out here.
$address = '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}'
$text = $text -replace "[ \t]*[<(\[]\s*(mailto:)?$address\s*[>)\]]", '' -replace $address, '(address left out)'
[IO.File]::WriteAllText($target, $text.TrimEnd() + "`n", $utf8)
'{0}: {1:N0} KB' -f $target, ((Get-Item $target).Length / 1KB)
