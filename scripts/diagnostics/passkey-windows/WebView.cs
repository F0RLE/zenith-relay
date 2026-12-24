// x64 .NET Framework host. No Relay profile, web bridge to the app, or network RP.
using System;
using System.IO;
using System.Windows.Forms;
using Microsoft.Web.WebView2.Core;

class LocalTest : Form
{
    const string Origin = "https://relay-passkey.test";
    CoreWebView2Controller controller;
    readonly string vector;
    readonly bool interactive;
    readonly Timer deadline = new Timer();
    int code = 1;

    LocalTest(string[] args)
    {
        interactive = args[0] == "interactive";
        vector = String.Join(",", args, 1, 4);
        Text = "Zenith Relay — WebAuthn test";
        Width = 620;
        Height = 380;
        ShowInTaskbar = interactive;
        if (!interactive) Opacity = 0;
        deadline.Interval = interactive ? 240000 : 25000;
        deadline.Tick += (s, e) => Finish("timeout", 1);
        Shown += Start;
        FormClosed += (s, e) => {
            deadline.Stop();
            if (controller != null) controller.Close();
        };
    }

    void Finish(string message, int result)
    {
        Console.WriteLine(message);
        code = result;
        BeginInvoke(new Action(Close));
    }

    async void Start(object sender, EventArgs args)
    {
        deadline.Start();
        try {
            string root = AppDomain.CurrentDomain.BaseDirectory;
            CoreWebView2Environment.SetLoaderDllFolderPath(root);
            var env = await CoreWebView2Environment.CreateAsync(null, Path.Combine(root, "profile"), null);
            Console.WriteLine("webview2=" + env.BrowserVersionString);
            controller = await env.CreateCoreWebView2ControllerAsync(Handle);
            controller.Bounds = ClientRectangle;
            Resize += (s, e) => controller.Bounds = ClientRectangle;
            var web = controller.CoreWebView2;
            web.Settings.AreDevToolsEnabled = false;
            web.Settings.AreHostObjectsAllowed = false;
            web.Settings.IsPasswordAutosaveEnabled = false;
            web.Settings.IsGeneralAutofillEnabled = false;
            web.SetVirtualHostNameToFolderMapping("relay-passkey.test", Path.Combine(root, "site"),
                                                  CoreWebView2HostResourceAccessKind.Deny);
            const string url = Origin + "/index.html";
            web.NavigationStarting += (s, e) => { e.Cancel = e.Uri != url; };
            web.NewWindowRequested += (s, e) => { e.Handled = true; };
            web.WebMessageReceived += (s, e) => {
                if (e.Source != url) return;
                string message = e.TryGetWebMessageAsString();
                switch (message) {
                    case "loaded":
                        web.PostWebMessageAsString((interactive ? "interactive," : "offline,") + vector);
                        break;
                    case "uv-available":
                    case "uv-unavailable":
                    case "create-request":
                    case "create-unfocused":
                    case "create-response":
                    case "get-request":
                    case "get-unfocused":
                    case "get-response":
                    case "offline-verified":
                        Console.WriteLine(message);
                        if (!interactive && message == "offline-verified") Finish("webview-ok", 0);
                        break;
                    case "verified":
                        Finish("interactive-verified", interactive ? 0 : 1);
                        break;
                    case "NotAllowedError":
                    case "SecurityError":
                    case "AbortError":
                    case "InvalidStateError":
                    case "NotSupportedError":
                    case "invalid":
                    case "unsupported":
                        Finish(message, 1);
                        break;
                }
            };
            web.Navigate(url);
        } catch (Exception error) {
            Finish(error.GetType().Name + ": " + error.HResult.ToString("X8"), 1);
        }
    }

    [STAThread]
    static int Main(string[] args)
    {
        if (args.Length != 5) return 64;
        Application.EnableVisualStyles();
        using (var form = new LocalTest(args)) {
            Application.Run(form);
            return form.code;
        }
    }
}
