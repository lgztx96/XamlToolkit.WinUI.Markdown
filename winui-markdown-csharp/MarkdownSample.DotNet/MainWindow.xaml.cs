using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Microsoft.Windows.Storage.Pickers;
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using Windows.Graphics;
using Windows.UI.ViewManagement;
using WinRT;
using XamlToolkit.WinUI.Markdown;
using MarkdownSample.DotNet.Helpers;

namespace MarkdownSample.DotNet;

/// <summary>
/// A Markdown playground for the two renderers. Each tab owns a document view with
/// its own editor and preview; the title bar menus drive every open tab.
/// </summary>
public sealed partial class MainWindow : Window
{
    private readonly DispatcherQueueTimer _streamTimer;
    private readonly Random _streamRandom = new();
    private readonly UISettings _uiSettings = new();
    private readonly List<DocumentView> _views = [];
    private readonly Dictionary<DocumentView, TabViewItem> _tabItems = [];

    private DocumentView? _activeView;
    private string _streamSource = "";
    private int _streamIndex;
    private bool _streaming;
    private bool _ready;
    private bool _useDirect2D = true;

    public MainWindow()
    {
        InitializeComponent();
        ExtendsContentIntoTitleBar = true;
        AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Standard;
        SetTitleBar(AppTitleBar);
        ResizeWindow();

        // A rough token stream: MarkdownView completes the unclosed delimiters between
        // ticks, so the preview never shows a dangling ** or backtick. One tick per
        // 60 Hz frame keeps the demo short without making the chunks predictable.
        _streamTimer = DispatcherQueue.CreateTimer();
        _streamTimer.Interval = TimeSpan.FromMilliseconds(16);
        _streamTimer.IsRepeating = true;
        _streamTimer.Tick += OnStreamTimerTick;
        _uiSettings.ColorValuesChanged += OnSystemColorValuesChanged;

        _ready = true;
        ApplyTheme();
        OpenSample();

        SetStatus("Ready");

        Closed += OnWindowClosed;
    }

    private void OnStreamTimerTick(DispatcherQueueTimer sender, object args)
    {
        OnStreamTick();
    }

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        _ready = false;
        _streamTimer.Stop();
        _streamTimer.Tick -= OnStreamTimerTick;
        _uiSettings.ColorValuesChanged -= OnSystemColorValuesChanged;

        foreach (var view in _views.ToArray())
        {
            DetachView(view);
        }

        foreach (var item in _tabItems.Values)
        {
            item.Content = null;
            item.Header = null;
        }

        _views.Clear();
        _tabItems.Clear();
        _activeView = null;
        _streamSource = "";
        _streamIndex = 0;
        _streaming = false;
    }

    private bool UseDirect2D => _useDirect2D;

    private static string SamplePath => Path.Combine(AppContext.BaseDirectory, "Samples", "samples.md");

    private void ResizeWindow()
    {
        try
        {
            var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(
                WinRT.Interop.WindowNative.GetWindowHandle(this));
            var appWindow = AppWindow.GetFromWindowId(windowId);
            var workArea = DisplayArea.GetFromWindowId(windowId, DisplayAreaFallback.Primary).WorkArea;
            appWindow.Resize(new SizeInt32
            {
                Width = Math.Clamp(workArea.Width - 80, 1000, 1440),
                Height = Math.Clamp(workArea.Height - 80, 680, 900),
            });
        }
        catch
        {
            // Sizing is cosmetic; the default size remains usable if the window is not
            // ready yet (for example in a very early host).
        }
    }

    private void OpenSample()
    {
        try
        {
            CreateDocument(File.ReadAllText(SamplePath), viewOnly: false, SamplePath, "samples.md");
        }
        catch (Exception ex)
        {
            SetStatus($"Could not load the sample: {ex.Message}");
        }
    }

    private DocumentView CreateDocument(
        string text,
        bool viewOnly,
        string? filePath = null,
        string? documentName = null)
    {
        var view = new DocumentView();
        ConfigureView(view);
        view.LoadDocument(text, viewOnly, filePath, documentName);
        AddTab(view);
        return view;
    }

    private void ConfigureView(DocumentView view)
    {
        view.SetRenderer(UseDirect2D, publish: false);
        view.SetAutoScroll(AutoScrollMenuItem.IsChecked);
        view.SetSelectionEnabled(SelectionMenuItem.IsChecked);
        view.SetBaseUrl(BaseUrlBox.Text ?? "");
        view.SetFontSize(EditorFontSizeSlider.Value);
        view.SetPreviewFontSize(PreviewFontSizeSlider.Value);
        view.SetWordWrap(WordWrapToggle.IsOn);
        view.SetTheme(Root.RequestedTheme);
        view.SetEditorPaneVisible(ShowEditorMenuItem.IsChecked);

        view.LinkClicked += OnViewLinkClicked;
        view.StatusMessage += OnViewStatusMessage;
        view.StatsChanged += OnViewStatsChanged;
        view.DirtyChanged += OnViewDirtyChanged;
        view.TextEdited += OnViewTextEdited;
    }

    private void OnViewLinkClicked(object? sender, LinkClickedEventArgs args)
    {
        SetStatus(args.Uri is null ? "Link clicked" : $"Link clicked: {args.Uri.AbsoluteUri}");
    }

    private void OnViewStatusMessage(object? sender, string message)
    {
        SetStatus(message);
    }

    private void OnViewStatsChanged(object? sender, EventArgs e)
    {
        if (sender is DocumentView view && ReferenceEquals(view, _activeView))
        {
            RefreshStats();
        }
    }

    private void OnViewDirtyChanged(object? sender, EventArgs e)
    {
        if (sender is DocumentView view)
        {
            UpdateTabHeader(view);
        }
    }

    private void OnViewTextEdited(object? sender, EventArgs e)
    {
        if (sender is DocumentView view
            && ReferenceEquals(view, _activeView)
            && _streaming)
        {
            StopStreaming("Streaming stopped: source changed");
        }
    }

    private void DetachView(DocumentView view)
    {
        view.LinkClicked -= OnViewLinkClicked;
        view.StatusMessage -= OnViewStatusMessage;
        view.StatsChanged -= OnViewStatsChanged;
        view.DirtyChanged -= OnViewDirtyChanged;
        view.TextEdited -= OnViewTextEdited;
        view.Close();
    }

    private void AddTab(DocumentView view)
    {
        var item = new TabViewItem
        {
            Header = view.DocumentName,
            IsClosable = true,
            Content = view,
            VerticalContentAlignment = VerticalAlignment.Center,
        };

        _views.Add(view);
        _tabItems[view] = item;
        DocumentTabs.TabItems.Add(item);
        DocumentTabs.SelectedItem = item;
    }

    private void UpdateTabHeader(DocumentView view)
    {
        if (_tabItems.TryGetValue(view, out var item))
        {
            item.Header = view.IsDirty ? $"{view.DocumentName} •" : view.DocumentName;
        }
    }

    [DynamicWindowsRuntimeCast(typeof(TabViewItem))]
    private void OnTabSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        if (_streaming)
        {
            StopStreaming("Streaming stopped");
        }

        _activeView = (DocumentTabs.SelectedItem as TabViewItem)?.Content as DocumentView;
        if (_activeView is { } view)
        {
            // A tab can be loaded while hidden or unloaded and recreated by TabView.
            // Reapply now and once more after the tab content is visible, because
            // WinUIEdit can recreate its default colours during that transition.
            view.SetTheme(Root.RequestedTheme);
            DispatcherQueue.TryEnqueue(() => view.SetTheme(Root.RequestedTheme));
        }
        RefreshStats();
    }

    private async void OnTabCloseRequested(TabView sender, TabViewTabCloseRequestedEventArgs args)
    {
        if (args.Tab.Content is not DocumentView view)
        {
            return;
        }

        if (view.IsDirty)
        {
            var dialog = new ContentDialog
            {
                Title = "Close document?",
                Content = $"{view.DocumentName} has unsaved changes. Closing it will discard them.",
                PrimaryButtonText = "Close",
                CloseButtonText = "Cancel",
                DefaultButton = ContentDialogButton.Close,
                XamlRoot = Root.XamlRoot,
            };

            if (await dialog.ShowAsync() != ContentDialogResult.Primary)
            {
                return;
            }
        }

        if (_streaming && ReferenceEquals(view, _activeView))
        {
            StopStreaming("Streaming stopped");
        }

        _views.Remove(view);
        _tabItems.Remove(view);
        sender.TabItems.Remove(args.Tab);
        // TabView can keep the removed item alive for its close animation; drop the
        // content so a closed document cannot stay reachable through that item.
        args.Tab.Content = null;
        args.Tab.Header = null;
        DetachView(view);

        if (ReferenceEquals(_activeView, view))
        {
            _activeView = null;
            RefreshStats();
        }
    }

    private void RefreshStats()
    {
        StatsText.Text = _activeView?.StatusDetails ?? "";
    }

    [DynamicWindowsRuntimeCast(typeof(FrameworkElement))]
    private void OnRendererMenuClick(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        var direct2D = (sender as FrameworkElement)?.Tag as string == "Direct2D";
        SetRendererMode(direct2D, publish: true);
    }

    private void SetRendererMode(bool direct2D, bool publish)
    {
        StopStreaming("Streaming stopped");
        _useDirect2D = direct2D;
        RendererDirect2DItem.IsChecked = direct2D;
        RendererXamlItem.IsChecked = !direct2D;
        ApplyRenderer(publish);
        SetStatus(direct2D
            ? "Renderer: MarkdownView (Direct2D)"
            : "Renderer: MarkdownTextBlock (XAML)");
    }

    private void ApplyRenderer(bool publish = true)
    {
        foreach (var view in _views)
        {
            view.SetRenderer(UseDirect2D, publish);
        }
    }

    [DynamicWindowsRuntimeCast(typeof(Flyout))]
    private void OnPaneToggleRequested(TitleBar sender, object args)
    {
        if (!_ready)
        {
            return;
        }

        if (SettingsFlyoutHost.Flyout is not Flyout flyout)
        {
            return;
        }

        if (flyout.IsOpen)
        {
            flyout.Hide();
            return;
        }

        flyout.ShowAt(sender, new FlyoutShowOptions
        {
            Placement = FlyoutPlacementMode.BottomEdgeAlignedLeft,
        });
    }

    private void OnToggleEditor(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        foreach (var view in _views)
        {
            view.SetEditorPaneVisible(ShowEditorMenuItem.IsChecked);
        }

        SetStatus(ShowEditorMenuItem.IsChecked ? "Editor shown" : "Preview only");
    }

    private void OnToggleAutoScroll(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        foreach (var view in _views)
        {
            view.SetAutoScroll(AutoScrollMenuItem.IsChecked);
        }

        SetStatus(AutoScrollMenuItem.IsChecked ? "Auto-scroll enabled" : "Auto-scroll disabled");
    }

    private void OnStreamIntervalMenuClick(object sender, RoutedEventArgs e)
    {
        if (sender is RadioMenuFlyoutItem { Tag: string tag }
            && int.TryParse(tag, out var milliseconds))
        {
            _streamTimer.Interval = TimeSpan.FromMilliseconds(milliseconds);
            SetStatus($"Streaming interval: {milliseconds} ms");
        }
    }

    private void OnToggleSelection(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        ApplySelectionSettings();
        SetStatus(SelectionMenuItem.IsChecked ? "Text selection enabled" : "Text selection disabled");
    }

    [DynamicWindowsRuntimeCast(typeof(FrameworkElement))]
    private void OnBackdropMenuClick(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        var acrylic = (sender as FrameworkElement)?.Tag as string == "Acrylic";
        try
        {
            SystemBackdrop = acrylic ? new DesktopAcrylicBackdrop() : new MicaBackdrop();
            SetStatus(acrylic ? "Backdrop: Acrylic" : "Backdrop: Mica");
        }
        catch (Exception ex)
        {
            SetStatus($"Backdrop unavailable: {ex.Message}");
        }
    }

    private void ApplySelectionSettings()
    {
        foreach (var view in _views)
        {
            view.SetSelectionEnabled(SelectionMenuItem.IsChecked);
        }
    }

    private void OnBaseUrlChanged(object sender, TextChangedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        ApplyBaseUrl();
    }

    private void ApplyBaseUrl()
    {
        var baseUrl = BaseUrlBox.Text ?? "";
        foreach (var view in _views)
        {
            view.SetBaseUrl(baseUrl);
        }
    }

    private void OnStream(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        if (_streaming)
        {
            StopStreaming("Streaming stopped");
            return;
        }

        StartStreaming();
    }

    private void StartStreaming()
    {
        if (_activeView is not { } view || view.Text.Length == 0)
        {
            SetStatus("There is no document to stream");
            return;
        }

        if (!UseDirect2D)
        {
            // Do not publish the full source just to switch renderer; Reset() follows.
            SetRendererMode(direct2D: true, publish: false);
        }

        _streamSource = view.Text;
        _streamIndex = 0;
        _streaming = true;
        StreamMenuItem.Text = "Stop streaming";

        view.BeginStream();

        SetStatus($"Streaming {_streamSource.Length:N0} characters through Append()");
        _streamTimer.Start();
    }

    private void StopStreaming(string message)
    {
        _streamTimer.Stop();
        StreamMenuItem.Text = "Start streaming";
        if (!_streaming)
        {
            return;
        }

        _streaming = false;
        SetStatus(message);
    }

    private void OnStreamTick()
    {
        if (!_streaming)
        {
            return;
        }

        if (_activeView is not { } view)
        {
            StopStreaming("Streaming stopped");
            return;
        }

        var remaining = _streamSource.Length - _streamIndex;
        if (remaining <= 0)
        {
            StopStreaming("Stream complete");
            return;
        }

        // Random chunk sizes make the demo exercise remend at arbitrary boundaries.
        // Large documents scale the chunk with the total size: every render has to walk
        // the accumulated stream, so using a few KB per frame for a 10 MB file would
        // queue thousands of expensive full-document updates.
        var chunk = _streamSource.Length > 100_000
            ? NextLargeStreamChunk(_streamSource.Length)
            : _streamRandom.Next(4, 33);
        var end = Math.Min(_streamIndex + chunk, _streamSource.Length);
        if (end < _streamSource.Length
            && char.IsHighSurrogate(_streamSource[end - 1])
            && char.IsLowSurrogate(_streamSource[end]))
        {
            end--;
        }

        if (end <= _streamIndex)
        {
            end = Math.Min(_streamIndex + 1, _streamSource.Length);
        }

        view.AppendStream(_streamSource[_streamIndex..end]);
        _streamIndex = end;

        var progress = 100.0 * _streamIndex / _streamSource.Length;

        if (_streamIndex >= _streamSource.Length)
        {
            StopStreaming("Stream complete");
            return;
        }

        SetStatus($"Streaming… {progress:0}% · {_streamIndex:N0} / {_streamSource.Length:N0} characters");
    }

    private int NextLargeStreamChunk(int sourceLength)
    {
        // Aim for roughly 80 visible updates instead of one update every 16 ms for
        // several minutes. The lower bound keeps remend boundaries varied; the upper
        // bound avoids one huge synchronous layout per tick on very large files.
        const int targetUpdates = 80;
        const int minChunk = 4 * 1024;
        const int maxChunk = 256 * 1024;
        var minimum = Math.Clamp(sourceLength / targetUpdates, minChunk, maxChunk);
        var maximum = Math.Min(minimum * 2, maxChunk * 2);
        return _streamRandom.Next(minimum, maximum + 1);
    }

    private void OnCollectGarbage(object sender, RoutedEventArgs e)
    {
        const double megabyte = 1024.0 * 1024.0;
        var before = GC.GetTotalMemory(forceFullCollection: false);
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        var after = GC.GetTotalMemory(forceFullCollection: true);
        MemoryStatus.Text = $"Managed memory: {before / megabyte:F1} → {after / megabyte:F1} MB";
        SetStatus("Collected managed garbage");
    }

    private void OnThemeRadioChecked(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        ApplyTheme();
    }

    private void ApplyTheme()
    {
        var theme = ThemeSystemRadio.IsChecked == true
            ? DetectSystemTheme()
            : ThemeLightRadio.IsChecked == true
                ? ElementTheme.Light
                : ElementTheme.Dark;

        if (Root.RequestedTheme != theme)
        {
            Root.RequestedTheme = theme;
        }

        TitleBarHelper.ApplyTheme(this, theme);

        foreach (var view in _views)
        {
            view.SetTheme(theme);
        }
    }

    private ElementTheme DetectSystemTheme()
    {
        var background = _uiSettings.GetColorValue(UIColorType.Background);
        var luminance = (0.2126 * background.R + 0.7152 * background.G + 0.0722 * background.B) / 255.0;
        return luminance < 0.5 ? ElementTheme.Dark : ElementTheme.Light;
    }

    private void OnSystemColorValuesChanged(UISettings sender, object args)
    {
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_ready && ThemeSystemRadio.IsChecked == true)
            {
                ApplyTheme();
            }
        });
    }

    private void OnEditorFontSizeChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        ApplyEditorFontSize();
    }

    private void ApplyEditorFontSize()
    {
        var fontSize = EditorFontSizeSlider.Value;
        foreach (var view in _views)
        {
            view.SetFontSize(fontSize);
        }
    }

    private void OnPreviewFontSizeChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        foreach (var view in _views)
        {
            view.SetPreviewFontSize(e.NewValue);
        }
    }

    private void OnWordWrapToggled(object sender, RoutedEventArgs e)
    {
        if (!_ready)
        {
            return;
        }

        ApplyEditorWrap();
        SetStatus(WordWrapToggle.IsOn ? "Word wrap enabled" : "Word wrap disabled");
    }

    private void ApplyEditorWrap()
    {
        var wrap = WordWrapToggle.IsOn;
        foreach (var view in _views)
        {
            view.SetWordWrap(wrap);
        }
    }

    private async void OnOpenMarkdown(object sender, RoutedEventArgs e)
    {
        var file = await PickMarkdownFileAsync();
        if (file is null)
        {
            return;
        }

        await OpenFileAsync(file.Path);
    }

    private async void OnSave(object sender, RoutedEventArgs e)
    {
        if (_activeView is not { } view)
        {
            SetStatus("There is no document to save");
            return;
        }

        await SaveAsync(view);
    }

    private async void OnSaveAs(object sender, RoutedEventArgs e)
    {
        if (_activeView is not { } view)
        {
            SetStatus("There is no document to save");
            return;
        }

        await SaveAsAsync(view);
    }

    private void OnExit(object sender, RoutedEventArgs e)
    {
        Close();
    }

    private async Task OpenFileAsync(string path)
    {
        var existing = _views.FirstOrDefault(view =>
            view.FilePath is not null
            && string.Equals(view.FilePath, path, StringComparison.OrdinalIgnoreCase));
        if (existing is not null)
        {
            DocumentTabs.SelectedItem = _tabItems[existing];
            SetStatus($"{existing.DocumentName} is already open");
            return;
        }

        try
        {
            var text = await File.ReadAllTextAsync(path);
            CreateDocument(text, viewOnly: false, path, Path.GetFileName(path));
            SetStatus($"Opened {Path.GetFileName(path)}");
        }
        catch (Exception ex)
        {
            SetStatus($"Open failed: {ex.Message}");
        }
    }

    private async Task<bool> SaveAsync(DocumentView view)
    {
        if (view.FilePath is null)
        {
            return await SaveAsAsync(view);
        }

        try
        {
            await File.WriteAllTextAsync(view.FilePath, view.Text);
            view.MarkSaved();
            UpdateTabHeader(view);
            SetStatus($"Saved {view.DocumentName}");
            return true;
        }
        catch (Exception ex)
        {
            SetStatus($"Save failed: {ex.Message}");
            return false;
        }
    }

    private async Task<bool> SaveAsAsync(DocumentView view)
    {
        var picker = new FileSavePicker(AppWindow.Id)
        {
            SuggestedFileName = Path.GetFileNameWithoutExtension(view.DocumentName),
            DefaultFileExtension = ".md",
        };

        picker.FileTypeChoices.Add("Markdown", new List<string> { ".md" });

        var file = await picker.PickSaveFileAsync();
        if (file is null)
        {
            return false;
        }

        view.SetFile(file.Path);
        UpdateTabHeader(view);
        return await SaveAsync(view);
    }

    /// <summary>
    /// Large-file test path: feed MarkdownView directly and hide the editor. A multi-
    /// megabyte editor still lays out its own document and would hide the renderer's
    /// performance.
    /// </summary>
    private async void OnOpenViewOnly(object sender, RoutedEventArgs e)
    {
        var file = await PickMarkdownFileAsync();
        if (file is null)
        {
            return;
        }

        try
        {
            var text = await File.ReadAllTextAsync(file.Path);
            var view = CreateDocument(text, viewOnly: true, file.Path, Path.GetFileName(file.Path));
            view.SetEditorPaneVisible(false);
            SetStatus($"Opened {Path.GetFileName(file.Path)} in view-only mode");
        }
        catch (Exception ex)
        {
            SetStatus($"Open failed: {ex.Message}");
        }
    }

    private async void OnAbout(object sender, RoutedEventArgs e)
    {
        var uri = new Uri("https://github.com/lgztx96/XamlToolkit.WinUI.Markdown");
        try
        {
            if (!await Windows.System.Launcher.LaunchUriAsync(uri))
            {
                SetStatus($"Could not open {uri}");
            }
        }
        catch (Exception ex)
        {
            SetStatus($"Could not open {uri}: {ex.Message}");
        }
    }

    private async Task<PickFileResult> PickMarkdownFileAsync()
    {
        var picker = new FileOpenPicker(AppWindow.Id);
        picker.FileTypeFilter.Add(".md");
        picker.FileTypeFilter.Add(".markdown");
        picker.FileTypeFilter.Add(".txt");
        return await picker.PickSingleFileAsync();
    }

    private void SetStatus(string message)
    {
        StatusText.Text = message;
    }

    private void OnReset(object sender, RoutedEventArgs e)
    {
        StopStreaming("Streaming stopped");

        try
        {
            var path = SamplePath;
            var sample = _views.FirstOrDefault(view =>
                view.FilePath is not null
                && string.Equals(view.FilePath, path, StringComparison.OrdinalIgnoreCase));

            if (sample is not null)
            {
                sample.LoadDocument(
                    File.ReadAllText(path),
                    viewOnly: false,
                    filePath: path,
                    documentName: "samples.md");
                DocumentTabs.SelectedItem = _tabItems[sample];
            }
            else
            {
                CreateDocument(File.ReadAllText(path), viewOnly: false, path, "samples.md");
            }

            SetStatus("Sample reloaded");
        }
        catch (Exception ex)
        {
            SetStatus($"Could not load the sample: {ex.Message}");
        }
    }
}