#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    // There is no console to print to, so keep a note of why the app stopped.
    std::panic::set_hook(Box::new(|info| note(&format!("panic: {info}"))));
    if let Err(err) = run() {
        note(&format!("stopped: {err}"));
        eprintln!("OSminiAI-Desktop: {err}");
        std::process::exit(1);
    }
}

fn note(line: &str) {
    use std::io::Write;
    if let Some(dir) = std::env::home_dir().map(|home| home.join(".osminiai")) {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("desktop-crash.log"));
        if let Ok(mut file) = file {
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |t| t.as_secs());
            let _ = writeln!(file, "{time} {line}");
        }
    }
}

fn run() -> osminiai::Result<()> {
    #[cfg(all(windows, feature = "desktop-gui"))]
    {
        return windows_desktop::run();
    }
    #[cfg(all(target_os = "linux", feature = "desktop-gui"))]
    {
        return linux_desktop::run(note);
    }
    #[cfg(not(all(any(windows, target_os = "linux"), feature = "desktop-gui")))]
    {
        Err(osminiai::OsMiniError::Other(
            "OSminiAI-Desktop requires building with --features desktop-gui on Windows or Linux."
                .into(),
        ))
    }
}

#[cfg(all(target_os = "linux", feature = "desktop-gui"))]
#[path = "../desktop_linux.rs"]
mod linux_desktop;

#[cfg(all(windows, feature = "desktop-gui"))]
mod windows_desktop {
    static BOOT_ATTEMPTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    use osminiai::companion::hub::Focus;
    use osminiai::config::{default_home, Capabilities, KernelConfig};
    use osminiai::desktop::{DESKTOP_WINDOW_HEIGHT, DESKTOP_WINDOW_TITLE, DESKTOP_WINDOW_WIDTH};
    use osminiai::kernel::Kernel;
    use osminiai::server::{serve_with, ServeOptions};
    use std::sync::mpsc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tao::dpi::{LogicalSize, PhysicalPosition};
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::{Icon, WindowBuilder};
    use wry::WebViewBuilder;

    #[derive(Debug, Clone, Copy)]
    enum UserEvent {
        Focus(Focus),
        HideChat,
        Quit,
    }

    pub fn run() -> osminiai::Result<()> {
        if tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(osminiai::updater::startup_repair())
        {
            return Ok(());
        }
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
            .map(|pair| std::path::PathBuf::from(&pair[1]))
            .unwrap_or_else(default_home);

        let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
        let proxy = event_loop.create_proxy();
        let focus_proxy = proxy.clone();
        let native_focus = Arc::new(move |agents| {
            let _ = focus_proxy.send_event(UserEvent::Focus(agents));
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
                                let retryable = text.contains("Access is denied")
                                    || text.contains("already open")
                                    || text.contains("being used by another process");
                                let attempts = BOOT_ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
                            bind: "127.0.0.1:0".into(),
                            open_browser: false,
                            fallback_ports: false,
                            dashboard_banner: false,
                            launch_mini: osminiai::companion::should_launch_desktop(no_mini),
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
                        eprintln!("OSminiAI-Desktop server stopped: {err}");
                    }
                });
            })
            .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;

        let addr = ready_rx
            .recv_timeout(Duration::from_secs(15))
            .map_err(|_| osminiai::OsMiniError::Other("dashboard server did not start".into()))?;
        let url = format!("http://127.0.0.1:{}/", addr.port());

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
        center_window(&window, &event_loop);

        let webview = WebViewBuilder::new()
            .with_initialization_script(&owner_script)
            .with_url(&url)
            .build(&window)
            .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;

        let chat_window = WindowBuilder::new()
            .with_title("Mini chat")
            .with_inner_size(LogicalSize::new(360., 480.))
            .with_decorations(false)
            .with_always_on_top(true)
            .with_visible(false)
            .build(&event_loop)
            .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;
        let close = proxy.clone();
        let chat = WebViewBuilder::new()
            .with_url(format!("{url}ui/mini-chat#popup"))
            .with_ipc_handler(move |req| {
                if req.body() == "close" {
                    let _ = close.send_event(UserEvent::HideChat);
                }
            })
            .build(&chat_window)
            .map_err(|e| osminiai::OsMiniError::Other(e.to_string()))?;

        let quit_proxy = proxy.clone();
        let health_port = addr.port();
        std::thread::spawn(move || {
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(5))
                .build();
            // A busy computer can make one check slow. Quitting on that closed the
            // app, and any sign-in with it, so only give up after many in a row.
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
                    super::note("stopped: the local server no longer answers");
                    let _ = quit_proxy.send_event(UserEvent::Quit);
                    break;
                }
            }
        });

        let mini_enabled = !no_mini;
        event_loop.run(move |event, _, control_flow| {
            *control_flow = ControlFlow::Wait;
            match event {
                Event::UserEvent(UserEvent::Focus(Focus::Chat(left,top,right,bottom)))=>{
                    let size=chat_window.outer_size();
                    let (w,h)=(size.width as i32,size.height as i32);
                    let mut x=left-w-6;
                    let mut y=bottom-h;
                    if let Some(monitor)=window.available_monitors().find(|m|{
                        let pos=m.position();
                        let size=m.size();
                        left>=pos.x && left<pos.x+size.width as i32 && top>=pos.y && top<pos.y+size.height as i32
                    }){
                        let pos=monitor.position();
                        let size=monitor.size();
                        if x<pos.x{x=right+6;}
                        x=x.min(pos.x+size.width as i32-w).max(pos.x);
                        y=y.min(pos.y+size.height as i32-h).max(pos.y);
                    }
                    chat_window.set_outer_position(PhysicalPosition::new(x,y));
                    chat_window.set_visible(true);
                    chat_window.set_focus();
                    let _=chat.focus();
                    let _=chat.evaluate_script("window.openPicker?.()");
                }
                Event::WindowEvent{window_id,event:WindowEvent::CloseRequested,..} if window_id==chat_window.id()=>chat_window.set_visible(false),
                Event::UserEvent(UserEvent::HideChat)=>chat_window.set_visible(false),
                Event::UserEvent(UserEvent::Focus(Focus::Dashboard(agents))) => {
                    chat_window.set_visible(false);
                    let _=webview.evaluate_script("window.pollMini?.()");
                    if agents {
                        let _ = webview.evaluate_script(
                            "if (location.hash === '#agents') openAgents(); else location.hash = 'agents';",
                        );
                    }
                    window.set_minimized(false);
                    window.set_visible(true);
                    window.set_focus();
                }
                Event::UserEvent(UserEvent::Quit) => {
                    *control_flow = ControlFlow::Exit;
                }
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    if mini_enabled {
                        window.set_visible(false);
                    } else {
                        let _ = reqwest::blocking::Client::new()
                            .post(format!("http://127.0.0.1:{}/api/shutdown", addr.port()))
                            .send();
                        *control_flow = ControlFlow::Exit;
                    }
                }
                _ => {}
            }
        });
    }

    fn load_window_icon() -> Option<Icon> {
        let image = osminiai::companion::decode_png(osminiai::companion::assets::TRAY_PNG).ok()?;
        Icon::from_rgba(image.pixels, image.width, image.height).ok()
    }

    fn center_window(
        window: &tao::window::Window,
        event_loop: &tao::event_loop::EventLoop<UserEvent>,
    ) {
        if let Some(monitor) = event_loop.primary_monitor() {
            let screen = monitor.size();
            let outer = window.outer_size();
            let x = ((screen.width as i32) - (outer.width as i32)) / 2;
            let y = ((screen.height as i32) - (outer.height as i32)) / 2;
            window.set_outer_position(PhysicalPosition::new(x.max(0), y.max(0)));
        }
    }
}
