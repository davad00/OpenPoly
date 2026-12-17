# Opens the 3D preview overlay for each sample asset in the running app and
# saves window screenshots. Uses posted window messages only (no focus steal).
# Prereq: app running with OPENPOLY_DATA_DIR pointing at a data dir whose
# library is the sample library (added via POST /directories/add); grid sorted
# by name: Bricks059, Duck, studio_small_09, Suzanne (2 columns at 1300 px).
param([string]$Out = (Join-Path $PSScriptRoot '..'), [string]$Suffix = '', [int]$Wait = 12)
. (Join-Path $PSScriptRoot 'win.ps1')
$h = Find-AppWindow
$cards = [ordered]@{ material = @(436, 340); gltf = @(683, 340); hdri = @(436, 640); obj = @(683, 640) }
foreach ($k in $cards.Keys) {
  $x, $y = $cards[$k]
  Place $h
  PClick $h $x $y; Start-Sleep -Milliseconds 500
  PClick $h $x $y -Double; Start-Sleep -Seconds $Wait
  Place $h; Save-Window $h (Join-Path $Out "viewer-$k$Suffix.png")
  if ($k -eq 'material') {
    foreach ($tab in @(@('wall', 657), @('map', 723))) {
      PClick $h $tab[1] 697; Start-Sleep -Seconds $Wait
      Place $h; Save-Window $h (Join-Path $Out "viewer-material-$($tab[0])$Suffix.png")
    }
  } else {
    PDrag $h 650 370 120 -60; Start-Sleep -Seconds $Wait
    Place $h; Save-Window $h (Join-Path $Out "viewer-$k-orbit$Suffix.png")
  }
  PClick $h 150 400; Start-Sleep -Seconds 1  # backdrop click closes
}
