function windowsToastScript(title, body) {
  const type = "Windows.UI.Notifications";
  const mgr = `[${type}.ToastNotificationManager, ${type}, ContentType = WindowsRuntime]`;
  const template = `[${type}.ToastTemplateType]::ToastText01`;
  const toast = `[${type}.ToastNotification]::new($xml)`;
  return [
    `${mgr} > $null`,
    `$xml = [${type}.ToastNotificationManager]::GetTemplateContent(${template})`,
    `$xml.GetElementsByTagName('text')[0].AppendChild($xml.CreateTextNode('${body}')) > $null`,
    `[${type}.ToastNotificationManager]::CreateToastNotifier('${title}').Show(${toast})`
  ].join("; ");
}
function notifyOSC777(title, body) {
  process.stdout.write(`\x1B]777;notify;${title};${body}\x07`);
}
function notifyOSC99(title, body) {
  process.stdout.write(`\x1B]99;i=1:d=0;${title}\x1B\\`);
  process.stdout.write(`\x1B]99;i=1:p=body;${body}\x1B\\`);
}
function notifyWindows(title, body) {
  const { execFile } = require("child_process");
  execFile("powershell.exe", ["-NoProfile", "-Command", windowsToastScript(title, body)]);
}
function notify(title, body) {
  if (process.env.WT_SESSION) {
    notifyWindows(title, body);
  } else if (process.env.KITTY_WINDOW_ID) {
    notifyOSC99(title, body);
  } else {
    notifyOSC777(title, body);
  }
}
function stdin_default(pi) {
  pi.on("agent_settled", async () => {
    notify("Pi", "Ready for input");
  });
}
export {
  stdin_default as default
};
