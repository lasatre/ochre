# Lists the controls of one window through UI Automation, the interface screen readers use.
# Only the mapping start uses it: an app may do extra work for as long as a screen reader is there.
param([Parameter(Mandatory)][long]$Window)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$root = [Windows.Automation.AutomationElement]::FromHandle([IntPtr]$Window)
$request = [Windows.Automation.CacheRequest]::new()
$request.Add([Windows.Automation.AutomationElement]::NameProperty)
$request.Add([Windows.Automation.AutomationElement]::BoundingRectangleProperty)
$request.Add([Windows.Automation.AutomationElement]::ControlTypeProperty)
$active = $request.Activate()
$wanted = foreach ($type in 'Button', 'Edit', 'Document', 'ListItem', 'TabItem', 'TreeItem', 'Hyperlink') {
    [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::$type)
}
$found = $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.OrCondition]::new([Windows.Automation.Condition[]]$wanted))
$active.Dispose()
$controls = foreach ($e in $found) {
    $r = $e.Cached.BoundingRectangle
    if ($e.Cached.Name -and -not $r.IsEmpty) { @{ name = $e.Cached.Name; rect = @($r.X, $r.Y, $r.Width, $r.Height) } }
}
ConvertTo-Json -Compress -Depth 4 @{ controls = @($controls) }
