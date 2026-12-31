Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics,ContentType=WindowsRuntime]
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($op, $type) { $t = $asTask.MakeGenericMethod($type).Invoke($null, @($op)); $t.Wait(-1) | Out-Null; $t.Result }
'max ' + [Windows.Media.Ocr.OcrEngine]::MaxImageDimension
'languages ' + (([Windows.Media.Ocr.OcrEngine]::AvailableRecognizerLanguages | ForEach-Object LanguageTag) -join ' ')
foreach ($file in Get-ChildItem $PSScriptRoot -Filter *.png) {
  $f = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($file.FullName)) ([Windows.Storage.StorageFile])
  $s = Await ($f.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
  $d = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($s)) ([Windows.Graphics.Imaging.BitmapDecoder])
  $b = Await ($d.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
  foreach ($tag in 'de-DE', 'en-US') {
    $e = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new($tag))
    if (-not $e) { "no engine $tag"; continue }
    $w = [Diagnostics.Stopwatch]::StartNew()
    $r = Await ($e.RecognizeAsync($b)) ([Windows.Media.Ocr.OcrResult])
    "== $($file.Name) $tag $($w.ElapsedMilliseconds) ms angle $($r.TextAngle)"
    foreach ($l in $r.Lines) { 'L ' + (($l.Words | ForEach-Object { $q = $_.BoundingRect; "$($_.Text)|$([int]$q.X),$([int]$q.Y),$([int]($q.X+$q.Width)),$([int]($q.Y+$q.Height))" }) -join "`t") }
  }
}
