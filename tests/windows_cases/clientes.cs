// A small desktop program for the cases: a list of clients and a form.
// It tells the test what it holds; "demo" does one row as a user would.
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Net;
using System.Windows.Forms;

class Clientes : Form {
    const string Site = "http://127.0.0.1:8791";
    readonly string kind;
    readonly List<string> rows = new List<string>();
    readonly DataGridView list = new DataGridView { Left = 20, Top = 60, Width = 620, Height = 380, ReadOnly = true, AllowUserToAddRows = false, AccessibleName = "Clientes" };
    readonly Button nuevo = new Button { Text = "Nuevo cliente", Left = 20, Top = 15, Width = 140, Height = 32 };

    static string Post(string path, string body) {
        using (var w = new WebClient { Encoding = System.Text.Encoding.UTF8 }) return w.UploadString(Site + path, body);
    }
    static string Q(string s) { return "\"" + s.Replace("\\", "\\\\").Replace("\"", "\\\"") + "\""; }
    void Tell() { Post("/", "{\"kind\":" + Q(kind) + ",\"rows\":[" + string.Join(",", rows) + "]}"); }

    class Alta : Form {
        public readonly TextBox nombre = new TextBox { Left = 120, Top = 20, Width = 260, AccessibleName = "Nombre" };
        public readonly TextBox correo = new TextBox { Left = 120, Top = 60, Width = 260, AccessibleName = "Correo" };
        public readonly ComboBox plan = new ComboBox { Left = 120, Top = 100, Width = 260, DropDownStyle = ComboBoxStyle.DropDownList, AccessibleName = "Plan" };
        public readonly CheckBox avisos = new CheckBox { Text = "Recibe avisos", Left = 120, Top = 140, Width = 200 };
        public readonly Button guardar = new Button { Text = "Guardar", Left = 120, Top = 190, Width = 100, Height = 32 };
        public string elegido = "Básico"; // what the program heard, not what the box shows
        readonly Label mal = new Label { Left = 120, Top = 165, Width = 260 };
        public Alta(Action<Alta> save) {
            Text = "Nuevo cliente"; TopMost = true; ClientSize = new Size(420, 240); StartPosition = FormStartPosition.CenterParent;
            plan.Items.AddRange(new object[] { "Básico", "Oro", "Plata" }); plan.SelectedIndex = 0;
            plan.SelectedIndexChanged += (s, e) => { elegido = plan.Text; };
            Controls.AddRange(new Control[] { new Label { Text = "Nombre", Left = 20, Top = 23 }, nombre, new Label { Text = "Correo", Left = 20, Top = 63 }, correo,
                new Label { Text = "Plan", Left = 20, Top = 103 }, plan, avisos, mal, guardar });
            guardar.Click += (s, e) => { if (!correo.Text.Contains("@")) { mal.Text = "El correo no es válido"; return; } save(this); Close(); };
        }
    }

    Alta open;
    Clientes(string kind, bool demo) {
        this.kind = kind; TopMost = demo; Text = "Clientes"; ClientSize = new Size(660, 460); StartPosition = FormStartPosition.Manual; Location = new Point(120, 90);
        foreach (var c in new[] { "Nombre", "Correo", "Plan", "Avisos" }) list.Columns.Add(c, c);
        Controls.Add(nuevo); Controls.Add(list);
        nuevo.Click += (s, e) => {
            open = new Alta(a => {
                list.Rows.Add(a.nombre.Text, a.correo.Text, a.plan.Text, a.avisos.Checked ? "sí" : "no");
                rows.Add("[" + Q(a.nombre.Text) + "," + Q(a.correo.Text) + "," + Q(a.elegido) + "," + Q(a.avisos.Checked ? "sí" : "no") + "]");
                Tell();
            });
            open.Show(this);
        };
        Shown += async (s, e) => {
            Tell();
            if (!demo) return;
            Func<int, System.Threading.Tasks.Task> wait = System.Threading.Tasks.Task.Delay;
            Func<Button, System.Threading.Tasks.Task> press = async b => {
                var p = b.PointToScreen(new Point(b.Width / 2, b.Height / 2));
                Post("/press", "[\"/click\"," + p.X + "," + p.Y + "]");
                await wait(1500); b.PerformClick(); await wait(700);
            };
            while (new WebClient().DownloadString(Site + "/watching") != "1") await wait(300);
            await wait(1000); await press(nuevo);
            open.nombre.Text = "Ana Ruiz"; await wait(600);
            open.correo.Text = "ana@x.com"; await wait(600);
            open.plan.Text = "Oro"; await wait(600);
            open.avisos.Checked = true; await wait(600);
            await press(open.guardar); await wait(700);
            Post("/shown", "[]");
        };
    }

    [System.Runtime.InteropServices.DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    [STAThread] static void Main(string[] a) {
        Application.ThreadException += (s, e) => System.IO.File.WriteAllText(Application.ExecutablePath + ".txt", e.Exception.ToString());
        SetProcessDPIAware(); Application.EnableVisualStyles();
        Application.Run(new Clientes(a[0], a.Length > 1));
    }
}
