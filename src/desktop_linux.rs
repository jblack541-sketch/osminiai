use gtk::cairo::{Format, ImageSurface, Operator};
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::glib::translate::{from_glib_full, FromGlibPtrNone, ToGlibPtr};
use gtk::prelude::*;
use osminiai::companion::compositor::premultiply_bgra;
use osminiai::companion::hub::Focus;
use osminiai::companion::{CompanionStatus, FrameRenderer, RgbaImage};
use osminiai::config::{default_home, Capabilities, KernelConfig};
use osminiai::desktop::{
    DESKTOP_MINI_TITLE, DESKTOP_WINDOW_HEIGHT, DESKTOP_WINDOW_TITLE, DESKTOP_WINDOW_WIDTH,
};
use osminiai::kernel::Kernel;
use osminiai::server::{serve_with, ServeOptions};
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::platform::unix::WindowExtUnix;
use tao::window::{Icon, Window, WindowBuilder};
use wry::{WebViewBuilder, WebViewBuilderExtUnix};

static BOOT_ATTEMPTS: AtomicU32 = AtomicU32::new(0);

const SNI_OBJECT_PATH: &str = "/StatusNotifierItem";
const SNI_INTERFACE: &str = "org.kde.StatusNotifierItem";
const MENU_OBJECT_PATH: &str = "/MenuBar";
const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
const WATCHER_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_OBJECT_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";

const MENU_ID_OPEN_DASHBOARD: i32 = 1;
const MENU_ID_TOGGLE_MINI: i32 = 2;
const MENU_ID_SEPARATOR: i32 = 3;
const MENU_ID_QUIT: i32 = 4;

const DASHBOARD_LOAD_NOTIFY_SCRIPT: &str = r#"
(function() {
  var sent = false;
  function notifyLoaded() {
    if (sent) return;
    if (location.protocol !== 'http:' && location.protocol !== 'https:') return;
    var text = (document.body && document.body.textContent) || '';
    if (text.indexOf('OSminiAI') === -1) return;
    try {
      if (window.ipc && typeof window.ipc.postMessage === 'function') {
        sent = true;
        window.ipc.postMessage('osminiai:dashboard-loaded');
      }
    } catch (_) {}
  }
  function scheduleNotify() {
    if (typeof requestAnimationFrame === 'function') {
      requestAnimationFrame(function() {
        requestAnimationFrame(notifyLoaded);
      });
    } else {
      setTimeout(notifyLoaded, 50);
    }
  }
  if (document.readyState === 'complete') {
    scheduleNotify();
  } else {
    window.addEventListener('load', scheduleNotify, { once: true });
  }
})();
"#;

const SNI_INTROSPECTION_XML: &str = r#"
<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="u" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="OverlayIconName" type="s" access="read"/>
    <property name="OverlayIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionMovieName" type="s" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <method name="ContextMenu">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="Activate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="SecondaryActivate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="Scroll">
      <arg name="delta" type="i" direction="in"/>
      <arg name="orientation" type="s" direction="in"/>
    </method>
    <signal name="NewTitle"/>
    <signal name="NewIcon"/>
    <signal name="NewAttentionIcon"/>
    <signal name="NewOverlayIcon"/>
    <signal name="NewToolTip"/>
    <signal name="NewStatus">
      <arg name="status" type="s"/>
    </signal>
  </interface>
</node>
"#;

const DBUSMENU_INTROSPECTION_XML: &str = r#"
<node>
  <interface name="com.canonical.dbusmenu">
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg name="parentId" type="i" direction="in"/>
      <arg name="recursionDepth" type="i" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="revision" type="u" direction="out"/>
      <arg name="layout" type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="properties" type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg name="id" type="i" direction="in"/>
      <arg name="name" type="s" direction="in"/>
      <arg name="value" type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg name="id" type="i" direction="in"/>
      <arg name="eventId" type="s" direction="in"/>
      <arg name="data" type="v" direction="in"/>
      <arg name="timestamp" type="u" direction="in"/>
    </method>
    <method name="EventGroup">
      <arg name="events" type="a(isvu)" direction="in"/>
      <arg name="idErrors" type="ai" direction="out"/>
    </method>
    <method name="AboutToShow">
      <arg name="id" type="i" direction="in"/>
      <arg name="needUpdate" type="b" direction="out"/>
    </method>
    <method name="AboutToShowGroup">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="updatesNeeded" type="ai" direction="out"/>
      <arg name="idErrors" type="ai" direction="out"/>
    </method>
    <signal name="ItemsPropertiesUpdated">
      <arg name="updatedProps" type="a(ia{sv})"/>
      <arg name="removedProps" type="a(ias)"/>
    </signal>
    <signal name="LayoutUpdated">
      <arg name="revision" type="u"/>
      <arg name="parent" type="i"/>
    </signal>
    <signal name="ItemActivationRequested">
      <arg name="id" type="i"/>
      <arg name="timestamp" type="u"/>
    </signal>
  </interface>
</node>
"#;

#[derive(Debug, Clone, Copy)]
enum UserEvent {
    Focus(Focus),
    ToggleMini,
    ToggleChat,
    HideChat,
    DashboardLoaded,
    TrayRegistered,
    Quit,
}

struct DesktopState {
    dashboard_url: String,
    tray_service: String,
    dashboard_visible: AtomicBool,
    dashboard_loaded: AtomicBool,
    mini_visible: AtomicBool,
    chat_visible: AtomicBool,
    tray_registered: AtomicBool,
    menu_revision: AtomicU32,
    actions_handled: AtomicU64,
    last_action: parking_lot::Mutex<String>,
    state_file: Option<PathBuf>,
}

impl DesktopState {
    fn new(
        dashboard_url: String,
        tray_service: String,
        mini_visible: bool,
        state_file: Option<PathBuf>,
    ) -> Self {
        Self {
            dashboard_url,
            tray_service,
            dashboard_visible: AtomicBool::new(true),
            dashboard_loaded: AtomicBool::new(false),
            mini_visible: AtomicBool::new(mini_visible),
            chat_visible: AtomicBool::new(false),
            tray_registered: AtomicBool::new(false),
            menu_revision: AtomicU32::new(1),
            actions_handled: AtomicU64::new(0),
            last_action: parking_lot::Mutex::new(String::from("startup")),
            state_file,
        }
    }

    fn record_action(&self, action: &str) {
        self.actions_handled.fetch_add(1, Ordering::SeqCst);
        *self.last_action.lock() = action.to_string();
        self.write_snapshot();
    }

    fn write_snapshot(&self) {
        let Some(path) = &self.state_file else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = serde_json::json!({
            "pid": std::process::id(),
            "dashboard_url": self.dashboard_url,
            "dashboard_visible": self.dashboard_visible.load(Ordering::SeqCst),
            "dashboard_loaded": self.dashboard_loaded.load(Ordering::SeqCst),
            "mini_visible": self.mini_visible.load(Ordering::SeqCst),
            "chat_visible": self.chat_visible.load(Ordering::SeqCst),
            "tray_service": self.tray_service,
            "tray_registered": self.tray_registered.load(Ordering::SeqCst),
            "menu_revision": self.menu_revision.load(Ordering::SeqCst),
            "actions_handled": self.actions_handled.load(Ordering::SeqCst),
            "last_action": self.last_action.lock().clone(),
            "webkit_disable_dmabuf_renderer": std::env::var(osminiai::desktop::WEBKIT_DISABLE_DMABUF_RENDERER_ENV).ok(),
            "webkit_disable_compositing_mode": std::env::var(osminiai::desktop::WEBKIT_DISABLE_COMPOSITING_MODE_ENV).ok(),
        });
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, payload.to_string() + "\n").is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

struct MiniRenderState {
    renderer: FrameRenderer,
    status: CompanionStatus,
    last_tick: Instant,
    last_frame: Option<RgbaImage>,
}

impl MiniRenderState {
    fn new(port: u16) -> osminiai::Result<Self> {
        let mut renderer = FrameRenderer::load()?;
        let status = CompanionStatus::idle(port);
        let initial = renderer.render(0.033, &status, true, false);
        Ok(Self {
            renderer,
            status,
            last_tick: Instant::now(),
            last_frame: Some(initial),
        })
    }

    fn tick(&mut self) -> &RgbaImage {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.016, 0.2);
        self.last_tick = now;
        let frame = self.renderer.render(dt, &self.status, true, false);
        self.last_frame = Some(frame);
        self.last_frame.as_ref().expect("rendered Mini frame")
    }

    fn trigger_wink(&mut self) {
        self.renderer.animator_mut().trigger_wink();
    }
}

pub fn run(note: fn(&str)) -> osminiai::Result<()> {
    osminiai::desktop::configure_linux_webkit_env();
    osminiai::updater::cleanup_leftover_old_binary();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let no_mini = args
        .iter()
        .any(|a| a == "--no-mini" || a == "--no-companion")
        || osminiai::companion::hub::env_disables_mini();
    let no_update = args.iter().any(|a| a == "--no-update-check")
        || osminiai::updater::env_disables_update();
    let home = args
        .windows(2)
        .find(|pair| pair[0] == "--home")
        .map(|pair| PathBuf::from(&pair[1]))
        .unwrap_or_else(default_home);
    let bind = args
        .windows(2)
        .find(|pair| pair[0] == "--bind")
        .map(|pair| pair[1].clone())
        .unwrap_or_else(|| "127.0.0.1:0".into());
    let state_file = args
        .windows(2)
        .find(|pair| pair[0] == "--state-file")
        .map(|pair| PathBuf::from(&pair[1]))
        .or_else(|| {
            std::env::var_os("OSMINIAI_DESKTOP_STATE_FILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        });

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let focus_proxy = proxy.clone();
    let native_focus = Arc::new(move |target| {
        let _ = focus_proxy.send_event(UserEvent::Focus(target));
    });

    let owner_script = osminiai::desktop_owner_setup();
    let (ready_tx, ready_rx) = mpsc::channel();
    let home_for_server = home.clone();
    let server_stopped = Arc::new(AtomicBool::new(false));
    let stopped = server_stopped.clone();
    let server_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("osminiai-desktop-server".into())
        .spawn(move || {
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            runtime.block_on(async move {
                let mut cfg = KernelConfig::new(home_for_server);
                cfg.default_session = "default".into();
                let kernel = loop {
                    match Kernel::boot(cfg.clone()).await {
                        Ok(kernel) => break kernel,
                        Err(err) => {
                            let text = err.to_string();
                            let retryable = text.contains("already open")
                                || text.contains("being used by another process")
                                || text.contains("Resource temporarily unavailable");
                            let attempts = BOOT_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
                            if retryable && attempts < 20 {
                                std::thread::sleep(Duration::from_millis(500));
                                continue;
                            }
                            panic!("boot kernel: {err}");
                        }
                    }
                };
                kernel
                    .ensure_session("default", Capabilities::all())
                    .expect("session");
                kernel.enable_warm_browser();
                let shutdown = kernel.clone();
                let result = serve_with(
                    kernel,
                    ServeOptions {
                        bind,
                        open_browser: false,
                        fallback_ports: false,
                        dashboard_banner: false,
                        launch_mini: false,
                        check_updates: !no_update,
                        idle_timeout_secs: None,
                        ready_tx: Some(ready_tx),
                        native_focus: Some(native_focus),
                    },
                )
                .await;
                shutdown.shutdown_warm_browser().await;
                drop(shutdown);
                stopped.store(true, Ordering::Release);
                let _ = server_proxy.send_event(UserEvent::Quit);
                if let Err(err) = result {
                    eprintln!("osminiai-desktop server stopped: {err}");
                }
            });
        })
        .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;

    let addr = ready_rx
        .recv_timeout(Duration::from_secs(20))
        .map_err(|_| osminiai::OsMiniError::Other("dashboard server did not start".into()))?;
    let url = format!("http://127.0.0.1:{}/", addr.port());
    let tray_service = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let state = Arc::new(DesktopState::new(
        url.clone(),
        tray_service.clone(),
        !no_mini,
        state_file,
    ));

    // Main native dashboard window (tao + wry WebKitGTK).
    let mut window_builder = WindowBuilder::new()
        .with_title(DESKTOP_WINDOW_TITLE)
        .with_inner_size(LogicalSize::new(
            DESKTOP_WINDOW_WIDTH,
            DESKTOP_WINDOW_HEIGHT,
        ))
        .with_resizable(true)
        .with_visible(true);
    if let Some(icon) = load_window_icon() {
        window_builder = window_builder.with_window_icon(Some(icon));
    }
    let window = window_builder
        .build(&event_loop)
        .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;
    center_window(
        &window,
        &event_loop,
        DESKTOP_WINDOW_WIDTH,
        DESKTOP_WINDOW_HEIGHT,
    );

    let main_vbox = window
        .default_vbox()
        .ok_or_else(|| osminiai::OsMiniError::Other("missing default GTK vbox".into()))?;
    let loaded_proxy = proxy.clone();
    let main_init_script = format!("{owner_script}\n{DASHBOARD_LOAD_NOTIFY_SCRIPT}");
    let webview = WebViewBuilder::new()
        .with_background_color((5, 6, 8, 255))
        .with_initialization_script(&main_init_script)
        .with_ipc_handler(move |req| {
            if req.body() == "osminiai:dashboard-loaded" {
                let _ = loaded_proxy.send_event(UserEvent::DashboardLoaded);
            }
        })
        .with_url(&url)
        .build_gtk(main_vbox)
        .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;
    main_vbox.show_all();
    window.gtk_window().show_all();

    // Floating Desktop Mini window (frameless, always-on-top, animated sprite + status bubble).
    // Build hidden first so we can request an RGBA visual and app-paintable surface before realization.
    let (mini_w, mini_h) = FrameRenderer::window_size(true);
    let mut mini_builder = WindowBuilder::new()
        .with_title(DESKTOP_MINI_TITLE)
        .with_inner_size(LogicalSize::new(mini_w as f64, mini_h as f64))
        .with_decorations(false)
        .with_always_on_top(true)
        .with_resizable(false)
        .with_transparent(true)
        .with_visible(false);
    if let Some(icon) = load_window_icon() {
        mini_builder = mini_builder.with_window_icon(Some(icon));
    }
    let mini_window = mini_builder
        .build(&event_loop)
        .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;
    configure_floating_gtk_window(&mini_window);
    let mini_gtk_win = mini_window.gtk_window();
    mini_gtk_win.connect_screen_changed(|win, _prev| {
        apply_rgba_visual(win.upcast_ref());
    });
    mini_gtk_win.connect_draw(|win, cr| {
        if gtk::prelude::WidgetExt::screen(win).is_some_and(|s| s.is_composited()) {
            cr.set_operator(Operator::Source);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            let _ = cr.paint();
        }
        glib::Propagation::Proceed
    });
    position_mini_window(&mini_window, &event_loop, mini_w as i32, mini_h as i32);

    let mini_vbox = mini_window
        .default_vbox()
        .ok_or_else(|| osminiai::OsMiniError::Other("missing Mini GTK vbox".into()))?;
    let mini_area = gtk::DrawingArea::new();
    mini_area.set_app_paintable(true);
    apply_rgba_visual(mini_area.upcast_ref());
    mini_area.set_size_request(mini_w as i32, mini_h as i32);
    mini_area.add_events(gdk::EventMask::BUTTON_PRESS_MASK);
    mini_vbox.pack_start(&mini_area, true, true, 0);
    mini_area.show();
    if !no_mini {
        mini_window.set_visible(true);
        mini_window.gtk_window().show_all();
        mini_area.queue_draw();
    }

    let mini_render = Rc::new(RefCell::new(MiniRenderState::new(addr.port())?));
    let draw_render = mini_render.clone();
    mini_area.connect_draw(move |widget, cr| {
        let composited = widget.screen().is_some_and(|s| s.is_composited());
        if composited {
            cr.set_operator(Operator::Source);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            let _ = cr.paint();
            cr.set_operator(Operator::Over);
        } else {
            let w = f64::from(widget.allocated_width().max(1));
            let h = f64::from(widget.allocated_height().max(1));
            draw_uncomposited_mini_card(cr, w, h);
            cr.set_operator(Operator::Over);
        }
        let render = draw_render.borrow();
        if let Some(frame) = render.last_frame.as_ref() {
            let bgra = premultiply_bgra(frame);
            let width = frame.width as i32;
            let height = frame.height as i32;
            if let Ok(stride) = Format::ARgb32.stride_for_width(frame.width) {
                if let Ok(surface) = ImageSurface::create_for_data(
                    bgra.into_boxed_slice(),
                    Format::ARgb32,
                    width,
                    height,
                    stride,
                ) {
                    let _ = cr.set_source_surface(&surface, 0.0, 0.0);
                    let _ = cr.paint();
                }
            }
        }
        glib::Propagation::Proceed
    });

    let click_proxy = proxy.clone();
    let click_render = mini_render.clone();
    mini_area.connect_button_press_event(move |_widget, event| {
        match event.button() {
            1 => {
                click_render.borrow_mut().trigger_wink();
                let _ = click_proxy.send_event(UserEvent::ToggleChat);
            }
            3 => {
                let _ = click_proxy.send_event(UserEvent::Focus(Focus::Dashboard(false)));
            }
            _ => {}
        }
        glib::Propagation::Stop
    });

    let anim_render = mini_render.clone();
    let anim_area = mini_area.clone();
    let anim_state = state.clone();
    glib::timeout_add_local(Duration::from_millis(66), move || {
        if anim_state.mini_visible.load(Ordering::SeqCst) {
            let _ = anim_render.borrow_mut().tick();
            anim_area.queue_draw();
        }
        glib::ControlFlow::Continue
    });

    // Floating Mini chat popup window (frameless, always-on-top, hidden until clicked).
    let chat_window = WindowBuilder::new()
        .with_title("Mini chat")
        .with_inner_size(LogicalSize::new(360.0, 480.0))
        .with_decorations(false)
        .with_always_on_top(true)
        .with_visible(false)
        .build(&event_loop)
        .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;
    configure_floating_gtk_window(&chat_window);
    let chat_vbox = chat_window
        .default_vbox()
        .ok_or_else(|| osminiai::OsMiniError::Other("missing chat GTK vbox".into()))?;
    let close_chat_proxy = proxy.clone();
    let chat = WebViewBuilder::new()
        .with_url(format!("{url}ui/mini-chat#popup"))
        .with_ipc_handler(move |req| {
            if req.body() == "close" {
                let _ = close_chat_proxy.send_event(UserEvent::HideChat);
            }
        })
        .build_gtk(chat_vbox)
        .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;

    // StatusNotifierItem (SNI) + com.canonical.dbusmenu tray on session D-Bus.
    let mut tray_handle = match TrayHandle::start(state.clone(), proxy.clone(), addr.port()) {
        Ok(handle) => Some(handle),
        Err(err) => {
            note(&format!("tray unavailable: {err}"));
            eprintln!("osminiai-desktop: system tray unavailable ({err})");
            None
        }
    };
    state.write_snapshot();

    // Local server health monitor (mirrors Windows desktop behavior).
    let quit_proxy = proxy.clone();
    let health_port = addr.port();
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build();
        let mut failed = 0;
        while !server_stopped.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(250));
            let Ok(client) = client.as_ref() else { break };
            match client
                .get(format!("http://127.0.0.1:{health_port}/health"))
                .send()
            {
                Ok(resp) if resp.status().is_success() => failed = 0,
                _ => failed += 1,
            }
            if failed >= 20 {
                if server_stopped.load(Ordering::Acquire) {
                    break;
                }
                note("stopped: the local server no longer answers");
                let _ = quit_proxy.send_event(UserEvent::Quit);
                break;
            }
        }
    });

    let mini_enabled = !no_mini;
    let shutdown_port = addr.port();
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::DashboardLoaded) => {
                state.dashboard_loaded.store(true, Ordering::SeqCst);
                window.gtk_window().queue_draw();
                state.write_snapshot();
            }
            Event::UserEvent(UserEvent::TrayRegistered) => {
                state.tray_registered.store(true, Ordering::SeqCst);
                state.write_snapshot();
            }
            Event::UserEvent(UserEvent::ToggleMini) => {
                let next = !state.mini_visible.load(Ordering::SeqCst);
                state.mini_visible.store(next, Ordering::SeqCst);
                mini_window.set_visible(next);
                if next {
                    configure_floating_gtk_window(&mini_window);
                    mini_window.gtk_window().show_all();
                    mini_window.gtk_window().present();
                    mini_area.queue_draw();
                } else {
                    chat_window.set_visible(false);
                    state.chat_visible.store(false, Ordering::SeqCst);
                }
                if let Some(tray) = tray_handle.as_ref() {
                    tray.emit_layout_updated();
                }
                state.record_action(if next { "show_mini" } else { "hide_mini" });
            }
            Event::UserEvent(UserEvent::ToggleChat) => {
                let next = !state.chat_visible.load(Ordering::SeqCst);
                if next {
                    let pos = mini_window
                        .outer_position()
                        .unwrap_or(PhysicalPosition::new(400, 300));
                    let size = mini_window.outer_size();
                    position_chat_window(
                        &window,
                        &chat_window,
                        pos.x,
                        pos.y,
                        pos.x + size.width as i32,
                        pos.y + size.height as i32,
                    );
                    chat_window.set_visible(true);
                    chat_window.gtk_window().present();
                    chat_window.set_focus();
                    let _ = chat.focus();
                    let _ = chat.evaluate_script("window.openPicker?.()");
                } else {
                    chat_window.set_visible(false);
                }
                state.chat_visible.store(next, Ordering::SeqCst);
                state.record_action(if next { "show_chat" } else { "hide_chat" });
            }
            Event::UserEvent(UserEvent::Focus(Focus::Chat(left, top, right, bottom))) => {
                position_chat_window(&window, &chat_window, left, top, right, bottom);
                chat_window.set_visible(true);
                chat_window.gtk_window().present();
                chat_window.set_focus();
                let _ = chat.focus();
                let _ = chat.evaluate_script("window.openPicker?.()");
                state.chat_visible.store(true, Ordering::SeqCst);
                state.record_action("focus_chat");
            }
            Event::UserEvent(UserEvent::HideChat) => {
                chat_window.set_visible(false);
                state.chat_visible.store(false, Ordering::SeqCst);
                state.record_action("hide_chat");
            }
            Event::UserEvent(UserEvent::Focus(Focus::Dashboard(agents))) => {
                chat_window.set_visible(false);
                state.chat_visible.store(false, Ordering::SeqCst);
                let _ = webview.evaluate_script("window.pollMini?.()");
                if agents {
                    let _ = webview.evaluate_script(
                        "if (location.hash === '#agents') openAgents(); else location.hash = 'agents';",
                    );
                }
                window.set_minimized(false);
                window.set_visible(true);
                window.gtk_window().present();
                window.set_focus();
                state.dashboard_visible.store(true, Ordering::SeqCst);
                state.record_action("open_dashboard");
            }
            Event::UserEvent(UserEvent::Quit) => {
                state.record_action("quit");
                let _ = tray_handle.take();
                let _ = reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(2))
                    .build()
                    .and_then(|client| {
                        client
                            .post(format!("http://127.0.0.1:{shutdown_port}/api/shutdown"))
                            .send()
                    });
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } if window_id == chat_window.id() => {
                chat_window.set_visible(false);
                state.chat_visible.store(false, Ordering::SeqCst);
                state.write_snapshot();
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } if window_id == mini_window.id() => {
                mini_window.set_visible(false);
                state.mini_visible.store(false, Ordering::SeqCst);
                if let Some(tray) = tray_handle.as_ref() {
                    tray.emit_layout_updated();
                }
                state.record_action("hide_mini");
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } if window_id == window.id() => {
                if mini_enabled && tray_handle.is_some() {
                    window.set_visible(false);
                    state.dashboard_visible.store(false, Ordering::SeqCst);
                    state.record_action("hide_dashboard");
                } else {
                    let _ = tray_handle.take();
                    let _ = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(2))
                        .build()
                        .and_then(|client| {
                            client
                                .post(format!("http://127.0.0.1:{shutdown_port}/api/shutdown"))
                                .send()
                        });
                    *control_flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}

fn apply_rgba_visual(widget: &gtk::Widget) {
    if widget.is_realized() {
        return;
    }
    if let Some(screen) = widget.screen() {
        if let Some(visual) = screen.rgba_visual() {
            widget.set_visual(Some(&visual));
        }
    }
}

fn draw_uncomposited_mini_card(cr: &gtk::cairo::Context, width: f64, height: f64) {
    // Dark canvas corners matching the OSminiAI dashboard background (#050608).
    cr.set_operator(Operator::Source);
    cr.set_source_rgb(0.020, 0.024, 0.031);
    let _ = cr.paint();

    // Inset rounded dark-navy card with a subtle teal outline when no compositor is active.
    cr.set_operator(Operator::Over);
    let inset = 2.0;
    let w = (width - inset * 2.0).max(8.0);
    let h = (height - inset * 2.0).max(8.0);
    let r = 16.0_f64.min(w * 0.25).min(h * 0.25);
    let x = inset;
    let y = inset;
    let right = x + w;
    let bottom = y + h;
    let pi = std::f64::consts::PI;
    let half_pi = std::f64::consts::FRAC_PI_2;

    cr.new_sub_path();
    cr.arc(right - r, y + r, r, -half_pi, 0.0);
    cr.arc(right - r, bottom - r, r, 0.0, half_pi);
    cr.arc(x + r, bottom - r, r, half_pi, pi);
    cr.arc(x + r, y + r, r, pi, pi + half_pi);
    cr.close_path();

    cr.set_source_rgb(0.051, 0.075, 0.125);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.176, 0.831, 0.749, 0.55);
    cr.set_line_width(1.5);
    let _ = cr.stroke();
}

fn configure_floating_gtk_window(window: &Window) {
    let gtk_win = window.gtk_window();
    gtk_win.set_keep_above(true);
    gtk_win.set_skip_taskbar_hint(true);
    gtk_win.set_skip_pager_hint(true);
    gtk_win.set_app_paintable(true);
    apply_rgba_visual(gtk_win.upcast_ref());
}

fn load_window_icon() -> Option<Icon> {
    let image = osminiai::companion::decode_png(osminiai::companion::assets::TRAY_PNG).ok()?;
    Icon::from_rgba(image.pixels, image.width, image.height).ok()
}

fn load_sni_icon_pixmap() -> Vec<(i32, i32, Vec<u8>)> {
    let Ok(image) = osminiai::companion::decode_png(osminiai::companion::assets::TRAY_PNG) else {
        return Vec::new();
    };
    let mut argb = Vec::with_capacity(image.pixels.len());
    for px in image.pixels.chunks_exact(4) {
        // SNI IconPixmap uses network byte order (big-endian ARGB32).
        argb.push(px[3]);
        argb.push(px[0]);
        argb.push(px[1]);
        argb.push(px[2]);
    }
    vec![(image.width as i32, image.height as i32, argb)]
}

fn center_window(
    window: &Window,
    event_loop: &EventLoop<UserEvent>,
    target_w: f64,
    target_h: f64,
) {
    window
        .gtk_window()
        .set_position(gtk::WindowPosition::Center);
    if let Some(monitor) = event_loop.primary_monitor() {
        let pos = monitor.position();
        let screen = monitor.size();
        let scale = monitor.scale_factor();
        let outer = window.outer_size();
        let eff_w = (outer.width as i32).max((target_w * scale).round() as i32);
        let eff_h = (outer.height as i32).max((target_h * scale).round() as i32);
        let x = pos.x + ((screen.width as i32) - eff_w).max(0) / 2;
        let y = pos.y + ((screen.height as i32) - eff_h).max(0) / 2;
        window.set_outer_position(PhysicalPosition::new(x, y));
    }
}

fn position_mini_window(window: &Window, event_loop: &EventLoop<UserEvent>, w: i32, h: i32) {
    if let Some(monitor) = event_loop.primary_monitor() {
        let pos = monitor.position();
        let screen = monitor.size();
        let x = pos.x + (screen.width as i32 - w - 28).max(0);
        let y = pos.y + (screen.height as i32 - h - 48).max(0);
        window.set_outer_position(PhysicalPosition::new(x, y));
    }
}

fn position_chat_window(
    main_window: &Window,
    chat_window: &Window,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) {
    let size = chat_window.outer_size();
    let (w, h) = (size.width as i32, size.height as i32);
    let mut x = left - w - 6;
    let mut y = bottom - h;
    if let Some(monitor) = main_window.available_monitors().find(|m| {
        let pos = m.position();
        let size = m.size();
        left >= pos.x
            && left < pos.x + size.width as i32
            && top >= pos.y
            && top < pos.y + size.height as i32
    }) {
        let pos = monitor.position();
        let size = monitor.size();
        if x < pos.x {
            x = right + 6;
        }
        x = x.min(pos.x + size.width as i32 - w).max(pos.x);
        y = y.min(pos.y + size.height as i32 - h).max(pos.y);
    }
    chat_window.set_outer_position(PhysicalPosition::new(x.max(0), y.max(0)));
}

type MethodCallFn =
    Box<dyn Fn(&str, &glib::Variant) -> Result<Option<glib::Variant>, (&'static str, String)>>;
type GetPropertyFn = Box<dyn Fn(&str) -> Result<glib::Variant, String>>;

struct DbusHandler {
    method_call: MethodCallFn,
    get_property: GetPropertyFn,
}

unsafe extern "C" fn method_call_trampoline(
    _connection: *mut gio::ffi::GDBusConnection,
    _sender: *const std::ffi::c_char,
    _object_path: *const std::ffi::c_char,
    _interface_name: *const std::ffi::c_char,
    method_name: *const std::ffi::c_char,
    parameters: *mut glib::ffi::GVariant,
    invocation: *mut gio::ffi::GDBusMethodInvocation,
    user_data: glib::ffi::gpointer,
) {
    let handler = &*(user_data as *const DbusHandler);
    let method = CStr::from_ptr(method_name).to_string_lossy();
    let params = glib::Variant::from_glib_none(parameters);
    match (handler.method_call)(&method, &params) {
        Ok(Some(reply)) => {
            gio::ffi::g_dbus_method_invocation_return_value(
                invocation,
                ToGlibPtr::<*mut glib::ffi::GVariant>::to_glib_none(&reply).0,
            );
        }
        Ok(None) => {
            gio::ffi::g_dbus_method_invocation_return_value(invocation, std::ptr::null_mut());
        }
        Err((err_name, err_msg)) => {
            let c_name = CString::new(err_name)
                .unwrap_or_else(|_| CString::new("org.freedesktop.DBus.Error.Failed").unwrap());
            let c_msg = CString::new(err_msg)
                .unwrap_or_else(|_| CString::new("D-Bus method call failed").unwrap());
            gio::ffi::g_dbus_method_invocation_return_dbus_error(
                invocation,
                c_name.as_ptr(),
                c_msg.as_ptr(),
            );
        }
    }
}

unsafe extern "C" fn get_property_trampoline(
    _connection: *mut gio::ffi::GDBusConnection,
    _sender: *const std::ffi::c_char,
    _object_path: *const std::ffi::c_char,
    _interface_name: *const std::ffi::c_char,
    property_name: *const std::ffi::c_char,
    error: *mut *mut glib::ffi::GError,
    user_data: glib::ffi::gpointer,
) -> *mut glib::ffi::GVariant {
    let handler = &*(user_data as *const DbusHandler);
    let prop = CStr::from_ptr(property_name).to_string_lossy();
    match (handler.get_property)(&prop) {
        Ok(val) => val.to_glib_full(),
        Err(msg) => {
            if !error.is_null() {
                let c_msg = CString::new(msg)
                    .unwrap_or_else(|_| CString::new("unknown property").unwrap());
                glib::ffi::g_set_error_literal(
                    error,
                    gio::ffi::g_dbus_error_quark(),
                    gio::ffi::G_DBUS_ERROR_UNKNOWN_PROPERTY,
                    c_msg.as_ptr(),
                );
            }
            std::ptr::null_mut()
        }
    }
}

unsafe extern "C" fn destroy_dbus_handler(user_data: glib::ffi::gpointer) {
    if !user_data.is_null() {
        drop(Box::from_raw(user_data as *mut DbusHandler));
    }
}

fn register_dbus_interface(
    conn: &gio::DBusConnection,
    object_path: &str,
    interface_info: &gio::DBusInterfaceInfo,
    handler: DbusHandler,
) -> Result<u32, String> {
    let c_path = CString::new(object_path).map_err(|e| e.to_string())?;
    let user_data = Box::into_raw(Box::new(handler)) as glib::ffi::gpointer;
    unsafe {
        let mut vtable: gio::ffi::GDBusInterfaceVTable = std::mem::zeroed();
        vtable.method_call = Some(method_call_trampoline);
        vtable.get_property = Some(get_property_trampoline);
        let mut err: *mut glib::ffi::GError = std::ptr::null_mut();
        let id = gio::ffi::g_dbus_connection_register_object(
            conn.to_glib_none().0,
            c_path.as_ptr(),
            ToGlibPtr::<*mut gio::ffi::GDBusInterfaceInfo>::to_glib_none(interface_info).0,
            &vtable,
            user_data,
            Some(destroy_dbus_handler),
            &mut err,
        );
        if id == 0 {
            drop(Box::from_raw(user_data as *mut DbusHandler));
            let msg = if !err.is_null() {
                let gerr: glib::Error = from_glib_full(err);
                gerr.to_string()
            } else {
                format!("failed to register D-Bus object at {object_path}")
            };
            return Err(msg);
        }
        Ok(id)
    }
}

struct TrayHandle {
    conn: gio::DBusConnection,
    state: Arc<DesktopState>,
    sni_reg_id: u32,
    menu_reg_id: u32,
    _sni_node: gio::DBusNodeInfo,
    _menu_node: gio::DBusNodeInfo,
    cleanup: Option<Box<dyn FnOnce()>>,
}

impl TrayHandle {
    fn start(
        state: Arc<DesktopState>,
        proxy: EventLoopProxy<UserEvent>,
        port: u16,
    ) -> Result<Self, String> {
        let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|e| format!("session D-Bus unavailable: {e}"))?;

        let sni_node = gio::DBusNodeInfo::for_xml(SNI_INTROSPECTION_XML)
            .map_err(|e| format!("SNI introspection XML error: {e}"))?;
        let sni_iface = sni_node
            .lookup_interface(SNI_INTERFACE)
            .ok_or_else(|| "missing StatusNotifierItem interface".to_string())?;

        let menu_node = gio::DBusNodeInfo::for_xml(DBUSMENU_INTROSPECTION_XML)
            .map_err(|e| format!("DBusMenu introspection XML error: {e}"))?;
        let menu_iface = menu_node
            .lookup_interface(MENU_INTERFACE)
            .ok_or_else(|| "missing com.canonical.dbusmenu interface".to_string())?;

        let icon_pixmap = load_sni_icon_pixmap().to_variant();
        let tooltip_body = format!("OSminiAI dashboard on :{}", port);
        let menu_obj_path = glib::Variant::parse(
            Some(glib::VariantTy::OBJECT_PATH),
            &format!("'{MENU_OBJECT_PATH}'"),
        )
        .map_err(|e| format!("invalid Menu object path: {e}"))?;

        let sni_proxy = proxy.clone();
        let sni_reg_id = register_dbus_interface(
            &conn,
            SNI_OBJECT_PATH,
            &sni_iface,
            DbusHandler {
                method_call: Box::new(move |method, _params| match method {
                    "Activate" => {
                        let _ = sni_proxy.send_event(UserEvent::Focus(Focus::Dashboard(false)));
                        Ok(None)
                    }
                    "SecondaryActivate" => {
                        let _ = sni_proxy.send_event(UserEvent::ToggleMini);
                        Ok(None)
                    }
                    "ContextMenu" | "Scroll" => Ok(None),
                    other => Err((
                        "org.freedesktop.DBus.Error.UnknownMethod",
                        format!("unknown method: {other}"),
                    )),
                }),
                get_property: Box::new(move |prop| match prop {
                    "Category" => Ok("ApplicationStatus".to_variant()),
                    "Id" => Ok("osminiai-desktop".to_variant()),
                    "Title" => Ok(DESKTOP_WINDOW_TITLE.to_variant()),
                    "Status" => Ok("Active".to_variant()),
                    "WindowId" => Ok(0u32.to_variant()),
                    "IconName" => Ok("".to_variant()),
                    "IconPixmap" => Ok(icon_pixmap.clone()),
                    "OverlayIconName" => Ok("".to_variant()),
                    "OverlayIconPixmap" => Ok(Vec::<(i32, i32, Vec<u8>)>::new().to_variant()),
                    "AttentionIconName" => Ok("".to_variant()),
                    "AttentionIconPixmap" => Ok(Vec::<(i32, i32, Vec<u8>)>::new().to_variant()),
                    "AttentionMovieName" => Ok("".to_variant()),
                    "ToolTip" => Ok((
                        String::new(),
                        Vec::<(i32, i32, Vec<u8>)>::new(),
                        DESKTOP_WINDOW_TITLE.to_string(),
                        tooltip_body.clone(),
                    )
                        .to_variant()),
                    "ItemIsMenu" => Ok(false.to_variant()),
                    "Menu" => Ok(menu_obj_path.clone()),
                    other => Err(format!("unknown SNI property: {other}")),
                }),
            },
        )?;

        let menu_state = state.clone();
        let menu_proxy = proxy.clone();
        let menu_reg_id = register_dbus_interface(
            &conn,
            MENU_OBJECT_PATH,
            &menu_iface,
            DbusHandler {
                method_call: Box::new(move |method, params| {
                    let mini_visible = menu_state.mini_visible.load(Ordering::SeqCst);
                    match method {
                        "GetLayout" => {
                            let parent_id = params.child_value(0).get::<i32>().unwrap_or(0);
                            let rev = menu_state.menu_revision.load(Ordering::SeqCst);
                            let layout = build_menu_layout(parent_id, mini_visible);
                            Ok(Some(glib::Variant::tuple_from_iter([
                                rev.to_variant(),
                                layout,
                            ])))
                        }
                        "GetGroupProperties" => {
                            let ids_var = params.child_value(0);
                            let mut entries = Vec::new();
                            for idx in 0..ids_var.n_children() {
                                if let Some(id) = ids_var.child_value(idx).get::<i32>() {
                                    if let Some(props) = menu_item_props(id, mini_visible) {
                                        entries.push(glib::Variant::tuple_from_iter([
                                            id.to_variant(),
                                            props,
                                        ]));
                                    }
                                }
                            }
                            let item_ty = glib::VariantTy::new("(ia{sv})")
                                .expect("valid DBusMenu group item type");
                            let arr = glib::Variant::array_from_iter_with_type(item_ty, entries);
                            Ok(Some(glib::Variant::tuple_from_iter([arr])))
                        }
                        "GetProperty" => {
                            let id = params.child_value(0).get::<i32>().unwrap_or(0);
                            let name = params.child_value(1).get::<String>().unwrap_or_default();
                            let val = menu_item_property(id, &name, mini_visible)
                                .unwrap_or_else(|| "".to_variant());
                            Ok(Some(glib::Variant::tuple_from_iter([
                                glib::Variant::from_variant(&val),
                            ])))
                        }
                        "Event" => {
                            let id = params.child_value(0).get::<i32>().unwrap_or(0);
                            let event_id =
                                params.child_value(1).get::<String>().unwrap_or_default();
                            dispatch_menu_event(&menu_proxy, id, &event_id);
                            Ok(None)
                        }
                        "EventGroup" => {
                            let events = params.child_value(0);
                            for idx in 0..events.n_children() {
                                let item = events.child_value(idx);
                                let id = item.child_value(0).get::<i32>().unwrap_or(0);
                                let event_id =
                                    item.child_value(1).get::<String>().unwrap_or_default();
                                dispatch_menu_event(&menu_proxy, id, &event_id);
                            }
                            Ok(Some(glib::Variant::tuple_from_iter([
                                Vec::<i32>::new().to_variant(),
                            ])))
                        }
                        "AboutToShow" => Ok(Some(glib::Variant::tuple_from_iter([
                            false.to_variant(),
                        ]))),
                        "AboutToShowGroup" => Ok(Some(glib::Variant::tuple_from_iter([
                            Vec::<i32>::new().to_variant(),
                            Vec::<i32>::new().to_variant(),
                        ]))),
                        other => Err((
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            format!("unknown dbusmenu method: {other}"),
                        )),
                    }
                }),
                get_property: Box::new(move |prop| match prop {
                    "Version" => Ok(3u32.to_variant()),
                    "TextDirection" => Ok("ltr".to_variant()),
                    "Status" => Ok("normal".to_variant()),
                    "IconThemePath" => Ok(Vec::<String>::new().to_variant()),
                    other => Err(format!("unknown dbusmenu property: {other}")),
                }),
            },
        )?;

        let own_service = state.tray_service.clone();
        let own_proxy = proxy.clone();
        let owner_id = gio::bus_own_name_on_connection(
            &conn,
            &own_service,
            gio::BusNameOwnerFlags::NONE,
            move |conn, name| {
                register_with_watcher(&conn, name, own_proxy.clone());
            },
            |_conn, _name| {},
        );

        let watch_service = state.tray_service.clone();
        let watch_proxy = proxy;
        let watcher_id = gio::bus_watch_name_on_connection(
            &conn,
            WATCHER_BUS_NAME,
            gio::BusNameWatcherFlags::NONE,
            move |conn, _name, _owner| {
                register_with_watcher(&conn, &watch_service, watch_proxy.clone());
            },
            |_conn, _name| {},
        );

        let cleanup: Box<dyn FnOnce()> = Box::new(move || {
            gio::bus_unwatch_name(watcher_id);
            gio::bus_unown_name(owner_id);
        });

        Ok(Self {
            conn,
            state,
            sni_reg_id,
            menu_reg_id,
            _sni_node: sni_node,
            _menu_node: menu_node,
            cleanup: Some(cleanup),
        })
    }

    fn emit_layout_updated(&self) {
        let rev = self.state.menu_revision.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.conn.emit_signal(
            None,
            MENU_OBJECT_PATH,
            MENU_INTERFACE,
            "LayoutUpdated",
            Some(&glib::Variant::tuple_from_iter([
                rev.to_variant(),
                0i32.to_variant(),
            ])),
        );
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
        unsafe {
            let raw = self.conn.to_glib_none().0;
            if self.sni_reg_id != 0 {
                gio::ffi::g_dbus_connection_unregister_object(raw, self.sni_reg_id);
            }
            if self.menu_reg_id != 0 {
                gio::ffi::g_dbus_connection_unregister_object(raw, self.menu_reg_id);
            }
        }
    }
}

fn register_with_watcher(
    conn: &gio::DBusConnection,
    service_name: &str,
    proxy: EventLoopProxy<UserEvent>,
) {
    let params = glib::Variant::tuple_from_iter([service_name.to_variant()]);
    conn.call(
        Some(WATCHER_BUS_NAME),
        WATCHER_OBJECT_PATH,
        WATCHER_INTERFACE,
        "RegisterStatusNotifierItem",
        Some(&params),
        None,
        gio::DBusCallFlags::NONE,
        3000,
        gio::Cancellable::NONE,
        move |result| {
            if result.is_ok() {
                let _ = proxy.send_event(UserEvent::TrayRegistered);
            }
        },
    );
}

fn dispatch_menu_event(proxy: &EventLoopProxy<UserEvent>, id: i32, event_id: &str) {
    if event_id != "clicked" {
        return;
    }
    match id {
        MENU_ID_OPEN_DASHBOARD => {
            let _ = proxy.send_event(UserEvent::Focus(Focus::Dashboard(false)));
        }
        MENU_ID_TOGGLE_MINI => {
            let _ = proxy.send_event(UserEvent::ToggleMini);
        }
        MENU_ID_QUIT => {
            let _ = proxy.send_event(UserEvent::Quit);
        }
        _ => {}
    }
}

fn make_menu_node(id: i32, props: glib::Variant, children: Vec<glib::Variant>) -> glib::Variant {
    let children_arr = glib::Variant::array_from_iter_with_type(
        glib::VariantTy::VARIANT,
        children.into_iter().map(|c| glib::Variant::from_variant(&c)),
    );
    glib::Variant::tuple_from_iter([id.to_variant(), props, children_arr])
}

fn menu_item_props(id: i32, mini_visible: bool) -> Option<glib::Variant> {
    let dict = glib::VariantDict::new(None);
    match id {
        0 => {
            dict.insert("children-display", "submenu");
        }
        MENU_ID_OPEN_DASHBOARD => {
            dict.insert("label", "Open Dashboard");
            dict.insert("enabled", true);
            dict.insert("visible", true);
        }
        MENU_ID_TOGGLE_MINI => {
            dict.insert("label", if mini_visible { "Hide Mini" } else { "Show Mini" });
            dict.insert("enabled", true);
            dict.insert("visible", true);
        }
        MENU_ID_SEPARATOR => {
            dict.insert("type", "separator");
            dict.insert("visible", true);
        }
        MENU_ID_QUIT => {
            dict.insert("label", "Quit OSminiAI");
            dict.insert("enabled", true);
            dict.insert("visible", true);
        }
        _ => return None,
    }
    Some(dict.end())
}

fn menu_item_property(id: i32, name: &str, mini_visible: bool) -> Option<glib::Variant> {
    match (id, name) {
        (0, "children-display") => Some("submenu".to_variant()),
        (MENU_ID_OPEN_DASHBOARD, "label") => Some("Open Dashboard".to_variant()),
        (MENU_ID_TOGGLE_MINI, "label") => {
            Some((if mini_visible { "Hide Mini" } else { "Show Mini" }).to_variant())
        }
        (MENU_ID_SEPARATOR, "type") => Some("separator".to_variant()),
        (MENU_ID_QUIT, "label") => Some("Quit OSminiAI".to_variant()),
        (MENU_ID_OPEN_DASHBOARD | MENU_ID_TOGGLE_MINI | MENU_ID_QUIT, "enabled") => {
            Some(true.to_variant())
        }
        (
            MENU_ID_OPEN_DASHBOARD | MENU_ID_TOGGLE_MINI | MENU_ID_SEPARATOR | MENU_ID_QUIT,
            "visible",
        ) => Some(true.to_variant()),
        _ => None,
    }
}

fn build_menu_layout(parent_id: i32, mini_visible: bool) -> glib::Variant {
    if parent_id != 0 {
        let props = menu_item_props(parent_id, mini_visible)
            .unwrap_or_else(|| glib::VariantDict::new(None).end());
        return make_menu_node(parent_id, props, Vec::new());
    }
    let children = [
        MENU_ID_OPEN_DASHBOARD,
        MENU_ID_TOGGLE_MINI,
        MENU_ID_SEPARATOR,
        MENU_ID_QUIT,
    ]
    .into_iter()
    .map(|id| make_menu_node(id, menu_item_props(id, mini_visible).unwrap(), Vec::new()))
    .collect();
    make_menu_node(0, menu_item_props(0, mini_visible).unwrap(), children)
}
