# Start the release app on a test data dir and add the test library through the local API.
param([string]$Exe = "$PSScriptRoot\..\..\target\release\openpoly.exe",
      [string]$Data = 'H:\opx-dnd\data', [string]$Library = 'H:\opx-dnd\lib')
$env:OPENPOLY_DATA_DIR = $Data
$env:OPENPOLY_OFFLINE = '1'
New-Item -ItemType Directory -Force $Data | Out-Null
$p = Start-Process $Exe -PassThru
Start-Sleep -Seconds 8
$port = (Get-Content "$Data\runtime.json" | ConvertFrom-Json).http_port
$body = @{ path = $Library } | ConvertTo-Json
$r = Invoke-RestMethod -Method Post "http://127.0.0.1:$port/directories/add" -ContentType application/json -Body $body
"app pid $($p.Id) port $port library: $($r.message)"
& "$PSScriptRoot\pin_app.ps1"
