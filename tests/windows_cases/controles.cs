// One of each control of a Windows program, in Windows Forms or WPF ("wpf").
// It tells the test what the program heard, never what a box shows.
using System;
using System.Collections.Generic;
using System.Net;
using WF = System.Windows.Forms;
using W = System.Windows;
using C = System.Windows.Controls;

static class Controles {
    static string kind;
    static readonly SortedDictionary<string, string> heard = new SortedDictionary<string, string>();
    // Says what was just done, as a program does: without it a model does it again.
    static WF.Label said;
    static string Q(string s) { return "\"" + s.Replace("\\", "\\\\").Replace("\"", "\\\"") + "\""; }
    static void Tell(string k = null, string v = null) {
        if (k != null) heard[k] = v;
        if (k != null && said != null) said.Text = "Hecho: " + k + " " + v;
        var all = new List<string> { "\"kind\":" + Q(kind) };
        foreach (var p in heard) all.Add(Q(p.Key) + ":" + Q(p.Value));
        using (var w = new WebClient { Encoding = System.Text.Encoding.UTF8 }) w.UploadString("http://127.0.0.1:8791/", "{" + string.Join(",", all) + "}");
    }
    [System.Runtime.InteropServices.DllImport("user32.dll")] static extern bool SetProcessDPIAware();

    [STAThread] static void Main(string[] a) {
        kind = a[0]; SetProcessDPIAware();
        if (kind == "dialogos") Dialogos(); else if (kind == "tabla_wpf") TablaWpf(); else if (kind == "tabla") Tabla(); else if (a.Length > 1) Wpf(); else Forms();
    }

    static void Forms() {
        WF.Application.EnableVisualStyles();
        var f = new WF.Form { Text = "Controles", ClientSize = new System.Drawing.Size(720, 520), StartPosition = WF.FormStartPosition.Manual, Location = new System.Drawing.Point(120, 90) };
        var bar = new WF.MenuStrip();
        var archivo = new WF.ToolStripMenuItem("Archivo");
        var exportar = new WF.ToolStripMenuItem("Exportar"); var limpiar = new WF.ToolStripMenuItem("Limpiar"); archivo.DropDownItems.Add(exportar); archivo.DropDownItems.Add(limpiar); bar.Items.Add(archivo);
        exportar.Click += (s, e) => Tell("menu", "exportar");
        limpiar.Click += (s, e) => Tell("limpiar", WF.MessageBox.Show(f, "¿Limpiar?", "Controles", WF.MessageBoxButtons.OKCancel).ToString());
        var tabs = new WF.TabControl { Left = 10, Top = 40, Width = 700, Height = 470 };
        var uno = new WF.TabPage("Datos"); var dos = new WF.TabPage("Avanzado"); tabs.TabPages.Add(uno); tabs.TabPages.Add(dos);
        var fecha = new WF.DateTimePicker { Left = 150, Top = 20, Width = 200, AccessibleName = "Fecha", Format = WF.DateTimePickerFormat.Short, Value = new DateTime(2026, 1, 1) };
        fecha.ValueChanged += (s, e) => Tell("fecha", fecha.Value.ToString("yyyy-MM-dd"));
        var cantidad = new WF.NumericUpDown { Left = 150, Top = 60, Width = 100, AccessibleName = "Cantidad", Maximum = 500 };
        cantidad.ValueChanged += (s, e) => Tell("cantidad", ((int)cantidad.Value).ToString());
        var urgente = new WF.RadioButton { Text = "Urgente", Left = 150, Top = 100, Width = 120 };
        var normal = new WF.RadioButton { Text = "Normal", Left = 280, Top = 100, Width = 120, Checked = true };
        urgente.CheckedChanged += (s, e) => { if (urgente.Checked) Tell("prioridad", "urgente"); };
        var lista = new WF.ListBox { Left = 150, Top = 140, Width = 200, Height = 90, AccessibleName = "Ciudad" };
        lista.Items.AddRange(new object[] { "Madrid", "Lugo", "Cádiz" });
        lista.SelectedIndexChanged += (s, e) => Tell("ciudad", lista.Text);
        var notas = new WF.TextBox { Left = 150, Top = 250, Width = 300, Height = 70, Multiline = true, AccessibleName = "Notas" };
        notas.TextChanged += (s, e) => Tell("notas", notas.Text);
        uno.Controls.AddRange(new WF.Control[] { fecha, cantidad, urgente, normal, lista, notas });
        var arbol = new WF.TreeView { Left = 20, Top = 20, Width = 250, Height = 200, AccessibleName = "Carpetas" };
        arbol.Nodes.Add("Facturas").Nodes.Add("Marzo");
        arbol.AfterSelect += (s, e) => Tell("carpeta", e.Node.Text);
        var borrar = new WF.Button { Text = "Vaciar filtro", Left = 300, Top = 20, Width = 140, Height = 32 };
        borrar.Click += (s, e) => Tell("aviso", WF.MessageBox.Show(f, "¿Vaciar el filtro?", "Controles", WF.MessageBoxButtons.YesNo).ToString());
        dos.Controls.Add(arbol); dos.Controls.Add(borrar);
        f.Controls.Add(tabs); f.Controls.Add(bar); f.MainMenuStrip = bar;
        f.Shown += (s, e) => Tell();
        WF.Application.Run(f);
    }

    // The "Save as" and "Open" windows of Windows, in a folder of the test.
    static void Dialogos() {
        WF.Application.EnableVisualStyles();
        var box = AppDomain.CurrentDomain.BaseDirectory;
        var f = new WF.Form { Text = "Controles", ClientSize = new System.Drawing.Size(720, 520), StartPosition = WF.FormStartPosition.Manual, Location = new System.Drawing.Point(120, 90) };
        var guardar = new WF.Button { Text = "Guardar informe", Left = 20, Top = 20, Width = 160, Height = 32 };
        guardar.Click += (s, e) => { using (var d = new WF.SaveFileDialog { InitialDirectory = box, RestoreDirectory = true, Filter = "Texto|*.txt|Datos|*.csv", FileName = "informe" })
            if (d.ShowDialog(f) == WF.DialogResult.OK) { System.IO.File.WriteAllText(d.FileName, "ok"); Tell("guardado", System.IO.Path.GetFileName(d.FileName)); } };
        var abrir = new WF.Button { Text = "Abrir datos", Left = 200, Top = 20, Width = 160, Height = 32 };
        abrir.Click += (s, e) => { using (var d = new WF.OpenFileDialog { InitialDirectory = box, RestoreDirectory = true })
            if (d.ShowDialog(f) == WF.DialogResult.OK) Tell("abierto", System.IO.Path.GetFileName(d.FileName)); };
        f.Controls.Add(guardar); f.Controls.Add(abrir);
        said = new WF.Label { Left = 20, Top = 480, Width = 600 }; f.Controls.Add(said);
        f.Shown += (s, e) => Tell();
        WF.Application.Run(f);
    }

    // A table to edit, rows that open with a double click, a right click menu
    // and an option far down a list.
    static void Tabla() {
        WF.Application.EnableVisualStyles();
        var f = new WF.Form { Text = "Controles", ClientSize = new System.Drawing.Size(720, 520), StartPosition = WF.FormStartPosition.Manual, Location = new System.Drawing.Point(120, 90) };
        var t = new WF.DataGridView { Left = 10, Top = 10, Width = 460, Height = 200, AccessibleName = "Productos", AllowUserToAddRows = false };
        t.Columns.Add("p", "Producto"); t.Columns.Add("c", "Precio");
        t.Rows.Add("Mesa", "10"); t.Rows.Add("Silla", "20"); t.Rows.Add("Cama", "30");
        t.CellValueChanged += (s, e) => { if (e.RowIndex >= 0) Tell("precio", t.Rows[e.RowIndex].Cells[0].Value + "=" + t.Rows[e.RowIndex].Cells[e.ColumnIndex].Value); };
        t.CellDoubleClick += (s, e) => Tell("ficha", (string)t.Rows[e.RowIndex].Cells[0].Value);
        var filas = new WF.ListView { Left = 10, Top = 230, Width = 300, Height = 120, View = WF.View.Details, FullRowSelect = true, AccessibleName = "Pedidos" };
        filas.Columns.Add("Pedido", 200); foreach (var x in new[] { "Pedido 1", "Pedido 2", "Pedido 3" }) filas.Items.Add(x);
        filas.ItemActivate += (s, e) => Tell("abierto", filas.SelectedItems[0].Text);
        var menu = new WF.ContextMenuStrip(); menu.Items.Add("Archivar").Click += (s, e) => Tell("archivado", filas.SelectedItems[0].Text);
        filas.ContextMenuStrip = menu;
        filas.DoubleClick += (s, e) => Tell("doble", filas.SelectedItems[0].Text);
        var larga = new WF.ListBox { Left = 340, Top = 230, Width = 200, Height = 120, AccessibleName = "Provincia" };
        for (var i = 1; i <= 60; i++) larga.Items.Add("Provincia " + i);
        larga.SelectedIndexChanged += (s, e) => Tell("provincia", larga.Text);
        f.Controls.AddRange(new WF.Control[] { t, filas, larga });
        said = new WF.Label { Left = 20, Top = 480, Width = 600 }; f.Controls.Add(said);
        f.Shown += (s, e) => Tell();
        WF.Application.Run(f);
    }

    public class Producto {
        string precio; public string Nombre { get; set; }
        public string Precio { get { return precio; } set { if (precio != null) Tell("precio", Nombre + "=" + value); precio = value; } }
    }

    static void TablaWpf() {
        var t = Named(new C.DataGrid { Height = 130, AutoGenerateColumns = false, CanUserAddRows = false }, "Productos");
        t.Columns.Add(new C.DataGridTextColumn { Header = "Nombre", Binding = new W.Data.Binding("Nombre"), Width = 150 });
        t.Columns.Add(new C.DataGridTextColumn { Header = "Precio", Binding = new W.Data.Binding("Precio"), Width = 100 });
        t.ItemsSource = new List<Producto> { new Producto { Nombre = "Mesa", Precio = "10" }, new Producto { Nombre = "Silla", Precio = "20" } };
        var plan = Named(new C.ComboBox { Width = 200 }, "Plan"); foreach (var x in new[] { "Basico", "Oro", "Plata" }) plan.Items.Add(x);
        plan.SelectionChanged += (s, e) => Tell("plan", (string)plan.SelectedItem);
        var filas = Named(new C.ListBox { Height = 80, Width = 250 }, "Pedidos"); foreach (var x in new[] { "Pedido 1", "Pedido 2", "Pedido 3" }) filas.Items.Add(x);
        filas.MouseDoubleClick += (s, e) => Tell("abierto", (string)filas.SelectedItem);
        var menu = new C.ContextMenu(); var archivar = new C.MenuItem { Header = "Archivar" }; archivar.Click += (s, e) => Tell("archivado", (string)filas.SelectedItem); menu.Items.Add(archivar); filas.ContextMenu = menu;
        var larga = Named(new C.ListBox { Height = 100, Width = 250 }, "Provincia"); for (var i = 1; i <= 60; i++) larga.Items.Add("Provincia " + i);
        larga.SelectionChanged += (s, e) => Tell("provincia", (string)larga.SelectedItem);
        var aviso = new C.CheckBox { Content = "Avisar" }; aviso.Checked += (s, e) => Tell("avisar", "si");
        var all = new C.StackPanel(); foreach (W.UIElement x in new W.UIElement[] { t, plan, filas, larga, aviso }) all.Children.Add(x);
        var w = new W.Window { Title = "Controles", Width = 720, Height = 520, Left = 100, Top = 70, Content = all };
        w.ContentRendered += (s, e) => Tell();
        new W.Application().Run(w);
    }

    static T Named<T>(T e, string name) where T : W.DependencyObject { W.Automation.AutomationProperties.SetName(e, name); return e; }

    static void Wpf() {
        var exportar = new C.MenuItem { Header = "Exportar" }; exportar.Click += (s, e) => Tell("menu", "exportar");
        var archivo = new C.MenuItem { Header = "Archivo" }; archivo.Items.Add(exportar);
        var bar = new C.Menu(); bar.Items.Add(archivo);
        var uno = new C.StackPanel { Margin = new W.Thickness(12) }; var dos = new C.StackPanel { Margin = new W.Thickness(12) };
        var fecha = Named(new C.DatePicker { Width = 200, SelectedDate = new DateTime(2026, 1, 1) }, "Fecha");
        fecha.SelectedDateChanged += (s, e) => Tell("fecha", fecha.SelectedDate.Value.ToString("yyyy-MM-dd"));
        var cantidad = Named(new C.TextBox { Width = 100 }, "Cantidad"); cantidad.TextChanged += (s, e) => Tell("cantidad", cantidad.Text);
        var urgente = new C.RadioButton { Content = "Urgente" }; urgente.Checked += (s, e) => Tell("prioridad", "urgente");
        var normal = new C.RadioButton { Content = "Normal", IsChecked = true };
        var lista = Named(new C.ListBox { Width = 200, Height = 80 }, "Ciudad");
        foreach (var x in new[] { "Madrid", "Lugo", "Cádiz" }) lista.Items.Add(x);
        lista.SelectionChanged += (s, e) => Tell("ciudad", (string)lista.SelectedItem);
        var notas = Named(new C.TextBox { Width = 300, Height = 60, AcceptsReturn = true }, "Notas"); notas.TextChanged += (s, e) => Tell("notas", notas.Text);
        foreach (W.UIElement x in new W.UIElement[] { fecha, cantidad, urgente, normal, lista, notas }) uno.Children.Add(x);
        var arbol = Named(new C.TreeView { Width = 250, Height = 150 }, "Carpetas");
        var facturas = new C.TreeViewItem { Header = "Facturas" }; var marzo = new C.TreeViewItem { Header = "Marzo" };
        facturas.Items.Add(marzo); arbol.Items.Add(facturas); marzo.Selected += (s, e) => Tell("carpeta", "Marzo");
        var borrar = new C.Button { Content = "Vaciar filtro", Width = 140 }; dos.Children.Add(arbol); dos.Children.Add(borrar);
        var tabs = new C.TabControl();
        tabs.Items.Add(new C.TabItem { Header = "Datos", Content = uno }); tabs.Items.Add(new C.TabItem { Header = "Avanzado", Content = dos });
        var all = new C.DockPanel(); C.DockPanel.SetDock(bar, C.Dock.Top); all.Children.Add(bar); all.Children.Add(tabs);
        var w = new W.Window { Title = "Controles", Width = 720, Height = 520, Left = 100, Top = 70, Content = all };
        borrar.Click += (s, e) => Tell("aviso", W.MessageBox.Show(w, "¿Vaciar el filtro?", "Controles", W.MessageBoxButton.YesNo).ToString());
        w.ContentRendered += (s, e) => Tell();
        new W.Application().Run(w);
    }
}
