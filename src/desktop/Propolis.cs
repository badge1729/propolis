using System;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

sealed class Propolis : Form
{
    // A reserved name avoids a multicast DNS lookup for .local.
    const string Host = "workspace.propolis.example";
    const string Page = "https://" + Host + "/index.html";
    static readonly UTF8Encoding Utf8 = new UTF8Encoding(false);
    readonly StreamWriter output = new StreamWriter(Console.OpenStandardOutput(), Utf8) { AutoFlush = true, NewLine = "\n" };
    readonly WebView2 web = new WebView2 { Dock = DockStyle.Fill, DefaultBackgroundColor = Color.FromArgb(30, 30, 32) };
    readonly string ui;
    readonly string capture;
    bool capturing;

    [DllImport("dwmapi.dll")]
    static extern int DwmSetWindowAttribute(IntPtr hwnd, int attribute, ref int value, int size);

    protected override void OnHandleCreated(EventArgs e)
    {
        base.OnHandleCreated(e);
        int dark = 1;
        if (DwmSetWindowAttribute(Handle, 20, ref dark, sizeof(int)) != 0)
            DwmSetWindowAttribute(Handle, 19, ref dark, sizeof(int));
    }

    [DllImport("user32.dll")]
    static extern bool SetProcessDpiAwarenessContext(IntPtr context);
    [DllImport("shell32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    static extern int SetCurrentProcessExplicitAppUserModelID(string appId);

    [STAThread]
    static int Main(string[] args)
    {
        try
        {
            if (args.Length != 1 && !(args.Length == 3 && args[1] == "--capture"))
                throw new ArgumentException("Start Propolis with the desktop launcher.");
            SetProcessDpiAwarenessContext(new IntPtr(-4));
            SetCurrentProcessExplicitAppUserModelID("Propolis.Workspace.Desktop");
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            using (var app = new Propolis(args)) Application.Run(app);
            return Environment.ExitCode;
        }
        catch (Exception error)
        {
            Console.Error.WriteLine(error.Message);
            return 1;
        }
    }

    Propolis(string[] args)
    {
        ui = Path.GetFullPath(args[0]);
        if (!File.Exists(Path.Combine(ui, "index.html"))) throw new FileNotFoundException("Missing Propolis interface.");
        if (args.Length == 3)
        {
            capture = Path.GetFullPath(args[2]);
            ShowInTaskbar = false;
            Opacity = 0;
        }
        Text = "Propolis Workspace";
        Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        BackColor = Color.FromArgb(30, 30, 32);
        StartPosition = FormStartPosition.CenterScreen;
        var area = Screen.PrimaryScreen.WorkingArea;
        float scale;
        using (var screen = Graphics.FromHwnd(IntPtr.Zero)) scale = screen.DpiX / 96f;
        ClientSize = new Size(Math.Min((int)(1440 * scale), area.Width - (int)(64 * scale)),
                              Math.Min((int)(900 * scale), area.Height - (int)(90 * scale)));
        MinimumSize = new Size(Math.Min(Width, (int)(900 * scale)), Math.Min(Height, (int)(600 * scale)));
        Controls.Add(web);
    }

    protected override bool ShowWithoutActivation { get { return capture != null; } }

    static bool IsPage(string url)
    {
        return url == Page || url.StartsWith(Page + "#", StringComparison.Ordinal);
    }

    protected override async void OnShown(EventArgs args)
    {
        base.OnShown(args);
        try
        {
            var profile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                                       "Propolis Workspace", "WebView2");
            var env = await CoreWebView2Environment.CreateAsync(null, profile);
            if (IsDisposed) return;
            await web.EnsureCoreWebView2Async(env);
            if (IsDisposed) return;
            var core = web.CoreWebView2;
            web.AllowExternalDrop = false;
            core.Settings.AreHostObjectsAllowed = false;
            core.Settings.AreDevToolsEnabled = false;
            core.Settings.IsStatusBarEnabled = false;
            core.Settings.AreDefaultContextMenusEnabled = false;
            core.Settings.IsGeneralAutofillEnabled = false;
            core.Settings.IsPasswordAutosaveEnabled = false;
            core.Settings.AreDefaultScriptDialogsEnabled = false;
            core.SetVirtualHostNameToFolderMapping(Host, ui, CoreWebView2HostResourceAccessKind.Deny);
            core.NavigationStarting += (s, e) => e.Cancel = !IsPage(e.Uri);
            core.FrameNavigationStarting += (s, e) => e.Cancel = true;
            core.NewWindowRequested += (s, e) => e.Handled = true;
            core.LaunchingExternalUriScheme += (s, e) => e.Cancel = true;
            core.DownloadStarting += (s, e) => e.Cancel = true;
            core.PermissionRequested += (s, e) => e.State = CoreWebView2PermissionState.Deny;
            core.WebMessageReceived += OnMessage;
            // Show the project actually rendered, including when several
            // monitors share the same executable and user profile.
            core.DocumentTitleChanged += (s, e) => {
                if (!IsDisposed && IsPage(core.Source) && core.DocumentTitle.StartsWith("Propolis Workspace", StringComparison.Ordinal))
                    Text = core.DocumentTitle;
            };
            core.NavigationCompleted += (s, e) => {
                if (!e.IsSuccess && e.WebErrorStatus != CoreWebView2WebErrorStatus.OperationCanceled)
                    Fail("Could not open the local interface (" + e.WebErrorStatus + ").");
            };
            core.Navigate(Page);
            ReadPipe();
            if (capture != null)
            {
                await Task.Delay(20000);
                if (!IsDisposed) Fail("Timed out waiting for the desktop preview.");
            }
        }
        catch (WebView2RuntimeNotFoundException) { Fail("Install Microsoft Edge WebView2 Runtime to run the desktop app."); }
        catch (Exception error) { Fail(error.Message); }
    }

    async void OnMessage(object sender, CoreWebView2WebMessageReceivedEventArgs args)
    {
        if (!IsPage(args.Source)) return;
        try
        {
            var line = args.WebMessageAsJson;
            output.WriteLine(line);
            if (capture == null || capturing || line != "{\"type\":\"painted\"}") return;
            capturing = true;
            await Task.Delay(180);
            if (IsDisposed) return;
            using (var file = File.Create(capture))
                await web.CoreWebView2.CapturePreviewAsync(CoreWebView2CapturePreviewImageFormat.Png, file);
            Close();
        }
        catch (Exception error) { Fail(error.Message); }
    }

    // Paths never come from the page. Windows filenames cannot contain tabs.
    string PickArchive(string request)
    {
        if (request == "@import")
        {
            using (var open = new OpenFileDialog { Filter = "Propolis archive|*.prop", Title = "Import project", RestoreDirectory = true })
            {
                if (open.ShowDialog(this) != DialogResult.OK) return "";
                var name = Path.GetFileNameWithoutExtension(open.FileName);
                if (String.IsNullOrWhiteSpace(name) || name == "." || name == "..") name = "Imported project";
                using (var folder = new FolderBrowserDialog { Description = "Choose a parent folder. Propolis will create a new project folder named " + name + "." })
                {
                    if (folder.ShowDialog(this) != DialogResult.OK) return "";
                    return open.FileName + "\t" + Path.Combine(folder.SelectedPath, name);
                }
            }
        }
        using (var save = new SaveFileDialog {
            Filter = "Propolis archive|*.prop", DefaultExt = "prop", RestoreDirectory = true,
            Title = "Export entire project including all investigations and project sources",
            FileName = request.Substring("@export\t".Length) + ".prop", OverwritePrompt = false
        })
        {
            while (save.ShowDialog(this) == DialogResult.OK)
            {
                if (!File.Exists(save.FileName)) return save.FileName;
                MessageBox.Show(this, "Choose a new archive name. Existing files are preserved.", "Propolis");
            }
            return "";
        }
    }

    async void ReadPipe()
    {
        try
        {
            using (var input = new StreamReader(Console.OpenStandardInput(), Utf8))
            {
                string line;
                while ((line = await input.ReadLineAsync()) != null)
                {
                    if (IsDisposed) return;
                    if (line == "@import" || line.StartsWith("@export\t", StringComparison.Ordinal))
                    {
                        string paths = "";
                        try { paths = PickArchive(line); }
                        catch (Exception error) { MessageBox.Show(this, error.Message, "Propolis"); }
                        output.WriteLine("@picked\t" + paths);
                        continue;
                    }
                    if (line == "@activate")
                    {
                        if (WindowState == FormWindowState.Minimized) WindowState = FormWindowState.Normal;
                        Activate();
                        continue;
                    }
                    if (line.Length > 0 && web.Source != null && IsPage(web.Source.AbsoluteUri))
                        web.CoreWebView2.PostWebMessageAsJson(line);
                }
            }
            if (!IsDisposed) Close();
        }
        catch (Exception error) { Fail(error.Message); }
    }

    void Fail(string message)
    {
        if (IsDisposed) return;
        Console.Error.WriteLine(message);
        Environment.ExitCode = 1;
        Close();
    }
}
