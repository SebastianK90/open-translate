# Does what packaged-app-check.mjs cannot do inside the app on Windows: looks for its window,
# answers the dialog for saving and copies a text twice with Ctrl held. It gets a command per
# line and sends one line of JSON back.
# powershell -File desktop-windows.ps1 <process ID of the app>
param([int]$App)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
Add-Type -Namespace Check -Name Keyboard -MemberDefinition '[DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, System.UIntPtr extra);'
$utf8 = New-Object System.Text.UTF8Encoding $false
$commands = New-Object System.IO.StreamReader ([Console]::OpenStandardInput()), $utf8
$answers = New-Object System.IO.StreamWriter ([Console]::OpenStandardOutput()), $utf8

function Find($parent, $scope, $property, $value) {
  $condition = New-Object System.Windows.Automation.PropertyCondition ([System.Windows.Automation.AutomationElement]::$property), $value
  $parent.FindAll([System.Windows.Automation.TreeScope]::$scope, $condition)
}
# Only visible windows are part of this tree.
function Windows { Find ([System.Windows.Automation.AutomationElement]::RootElement) Children ProcessIdProperty $App }

while ($null -ne ($line = $commands.ReadLine())) {
  $command, $argument = $line -split ' ', 2
  try {
    $value = switch ($command) {
      'window' { @(Windows | Where-Object { $_.Current.Name -eq 'Open Translate' }).Count -gt 0 }
      'save' {
        # The dialog belongs to the main window.
        $dialog = Windows | ForEach-Object { $_; Find $_ Children ClassNameProperty '#32770' } | Where-Object { $_.Current.ClassName -eq '#32770' } | Select-Object -First 1
        if ($null -eq $dialog) { $false; break }
        $name = Find $dialog Descendants AutomationIdProperty '1001' | Where-Object { $_.Current.ControlType.ProgrammaticName -eq 'ControlType.Edit' } | Select-Object -First 1
        $name.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($argument)
        [Console]::Error.WriteLine('DIALOG ' + $dialog.Current.Name); foreach ($e in (Find $dialog Descendants IsEnabledProperty $true)) { $v = $null; $has = $e.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$v); if ($has -or $e.Current.ControlType.ProgrammaticName -eq 'ControlType.Button') { [Console]::Error.WriteLine(('{0} | {1} | {2} | {3} | {4}' -f $e.Current.ControlType.ProgrammaticName, $e.Current.AutomationId, $e.Current.ClassName, $e.Current.Name, $(if ($has) { $v.Current.Value }))) } }
        (Find $dialog Children AutomationIdProperty '1')[0].GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        $true
      }
      'copy' {
        [Check.Keyboard]::keybd_event(0x11, 0, 0, [UIntPtr]::Zero)
        try {
          foreach ($time in 1, 2) { [System.Windows.Forms.Clipboard]::SetText($argument); Start-Sleep -Milliseconds 200 }
        } finally { [Check.Keyboard]::keybd_event(0x11, 0, 2, [UIntPtr]::Zero) }
        $true
      }
    }
    $answer = @{ value = $value }
  } catch { $answer = @{ error = "$_" } }
  $answers.WriteLine((ConvertTo-Json $answer -Compress))
  $answers.Flush()
}
