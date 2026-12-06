# Checks the MFT parser against a volume written by Windows itself.
#
# Needs an elevated shell. Creates a virtual disk, fills it with awkward files,
# and compares what sizehound reads from the raw volume with what the Windows
# API reports.
# Usage: ci\ntfs-windows.ps1 path\to\sizehound.exe
param([Parameter(Mandatory)][string]$Sizehound)
$ErrorActionPreference = 'Stop'
$Sizehound = (Resolve-Path $Sizehound).Path
$vhd = Join-Path ([IO.Path]::GetTempPath()) 'sizehound-test.vhdx'
$drive = 'V:'

function Invoke-Diskpart([string[]]$Lines) {
    $script = New-TemporaryFile
    Set-Content $script $Lines -Encoding ascii
    $output = diskpart /s $script
    if ($LASTEXITCODE -ne 0) { throw ($output -join "`n") }
    Remove-Item $script
}

if (Test-Path $vhd) { Remove-Item $vhd }
Invoke-Diskpart @(
    "create vdisk file=`"$vhd`" maximum=512 type=expandable",
    "select vdisk file=`"$vhd`"",
    'attach vdisk',
    'create partition primary',
    'format fs=ntfs quick label=hound',
    'assign letter=V')
try {
    Write-Host 'populating the volume'
    $random = [Random]::new(1)
    $sizes = 0, 1, 500, 700, 4096, 5000, 70000
    foreach ($d in 0..59) {
        $dir = New-Item -ItemType Directory "$drive\dir$d\nested\deeper" -Force
        foreach ($f in 0..49) {
            $bytes = [byte[]]::new($sizes[$random.Next($sizes.Count)])
            $random.NextBytes($bytes)
            [IO.File]::WriteAllBytes("$dir\file $f.bin", $bytes)
        }
    }
    [IO.File]::WriteAllText("$drive\日本語 ünïcödé 🦀.txt", 'names are UTF-16 on disk')

    # Enough long names to push the record's attributes into extension records.
    [IO.File]::WriteAllBytes("$drive\linked", [byte[]]::new(100000))
    foreach ($i in 0..59) {
        New-Item -ItemType HardLink -Target "$drive\linked" `
            -Path "$drive\dir0\another rather long name for the same file $i" | Out-Null
    }

    [IO.File]::WriteAllBytes("$drive\compressed.txt", [byte[]]::new(5MB))
    compact /c "$drive\compressed.txt" | Out-Null
    # Windows stores these in an alternate stream, which a listing does not count.
    Copy-Item "$env:WINDIR\System32\shell32.dll" "$drive\program.dll"
    compact /c /exe:lzx "$drive\program.dll" | Out-Null
    New-Item -ItemType File "$drive\sparse" | Out-Null
    fsutil sparse setflag "$drive\sparse" | Out-Null
    fsutil file seteof "$drive\sparse" 100000000 | Out-Null
    Set-Content "$drive\with-stream" 'visible'
    Set-Content "$drive\with-stream" -Stream hidden -Value ('y' * 20000)
    New-Item -ItemType Junction -Path "$drive\junction" -Target "$drive\dir0" | Out-Null

    $long = "\\?\$drive\" + ((1..8 | ForEach-Object { 'a long directory name to exceed the path limit' }) -join '\')
    [IO.Directory]::CreateDirectory($long) | Out-Null
    [IO.File]::WriteAllText("$long\deep.txt", 'deep')

    foreach ($i in 0..19) {
        [IO.File]::WriteAllBytes("$drive\dir1\deleted-$i.tmp", [byte[]]::new($i * 1000))
    }
    Write-VolumeCache V
    Remove-Item "$drive\dir1\deleted-*.tmp"
    Write-VolumeCache V

    $report = & $Sizehound verify "$drive\"
    $status = $LASTEXITCODE
    $report | Write-Host
    if ($status -ne 0) { throw "verify exited with status $status" }
    $agree = [int](($report | Select-String '^\s+([\d,]+)  files agree').Matches[0].Groups[1].Value -replace ',')
    if ($agree -lt 3050) { throw "only $agree files agreed, expected at least 3050" }

    Write-Host 'looking for the deleted files'
    $found = (& $Sizehound deleted "$drive\" -n 1000 | Select-String 'dir1/deleted-').Count
    Write-Host "$found of 20 still listed in the file table"
    if ($found -lt 15) { throw 'too few deleted files found' } # some records may be reused
}
finally {
    Invoke-Diskpart @("select vdisk file=`"$vhd`"", 'detach vdisk')
    Remove-Item $vhd
}
