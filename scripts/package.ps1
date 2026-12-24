#Requires -Version 7.0
param([string]$Destination = "$PSScriptRoot/../dist")
$ErrorActionPreference = 'Stop'
Push-Location "$PSScriptRoot/.."
try {
    $id = ConvertFrom-StringData (Get-Content identity.ini -Raw)
    $exe = $id.executable
    if ($exe -notmatch '^[\w -]+\.exe$') { throw 'Expected a plain executable name' }
    $stem = [IO.Path]::GetFileNameWithoutExtension($exe)
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Cargo metadata failed' }
    $version = $metadata.packages[0].version
    # Strip home and checkout paths from panic locations in the linked crates.
    $oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        $flags = @('-Ctarget-feature=+crt-static', "--remap-path-prefix=$($PWD.Path)=source", "--remap-path-prefix=$env:USERPROFILE=home")
        if ($env:CARGO_HOME) { $flags += "--remap-path-prefix=$env:CARGO_HOME=cargo" }
        $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
        cargo build --release --locked --bin sakjo
    } finally { $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags }
    if ($LASTEXITCODE) { throw 'Release build failed' }
    $binary = Get-Item (Join-Path $metadata.target_directory 'release/sakjo.exe')
    if ($binary.VersionInfo.ProductName -cne $id.name -or $binary.VersionInfo.OriginalFilename -cne $exe -or $binary.VersionInfo.ProductVersion -cne $version) {
        throw 'Executable metadata differs from identity.ini or Cargo.toml'
    }
    $bytes = [IO.File]::ReadAllBytes($binary.FullName)
    foreach ($encoding in [Text.Encoding]::UTF8,[Text.Encoding]::Unicode) {
        if ($encoding.GetString($bytes).Contains($env:USERPROFILE,[StringComparison]::OrdinalIgnoreCase)) {
            throw 'User profile detected in binary'
        }
    }
    $out = (New-Item -ItemType Directory -Force -Path $Destination).FullName
    $prefix = "$stem-$version"
    $portable = "$prefix-windows-x64.zip"
    $source = "$prefix-source.zip"
    Copy-Item -LiteralPath $binary.FullName -Destination "$out/$exe" -Force
    $legal = @('LICENSE','THIRD-PARTY-NOTICES.md','SECURITY.md','CHANGELOG.md')
    $rustCopyright = Join-Path (rustc --print sysroot) "share/doc/rust/COPYRIGHT-library.html"
    Compress-Archive -LiteralPath (@("$out/$exe",$rustCopyright) + $legal) -DestinationPath "$out/$portable" -Force
    # Explicit inputs keep local build products, VM logs and .git out of the archive.
    $files = $legal + @('README.md','build.rs','identity.ini','Cargo.lock','Cargo.toml','.gitignore','.cargo/config.toml')
    $files += (Get-ChildItem -File -Filter '*.ps1').Name
    $files += Get-ChildItem src,examples,assets,packages,tests,docs,scripts -Recurse -File -Force |
        ForEach-Object { [IO.Path]::GetRelativePath($PWD.Path,$_.FullName) }
    $files += 'bench-hidden.py'
    $archive = [IO.Compression.ZipArchive]::new([IO.File]::Create("$out/$source"),[IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($path in $files) {
            $item = Get-Item -Force -LiteralPath $path
            if ($item.Extension -in '.exe','.log','.zip','.pdb','.key','.pfx') { throw "Unexpected file $path" }
            $entry = "$prefix/" + $path.Replace('\','/')
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,$item.FullName,$entry)
        }
    } finally { $archive.Dispose() }
    @($exe,$portable,$source) | ForEach-Object {
        (Get-FileHash -LiteralPath "$out/$_").Hash.ToLowerInvariant() + '  ' + $_
    } | Set-Content "$out/SHA256SUMS.txt" -Encoding ascii
    Get-Content "$out/SHA256SUMS.txt"
} finally { Pop-Location }
