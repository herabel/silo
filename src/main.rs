mod app;
mod engine;
mod headless;
mod mcp;
mod runtime_env;
mod session;
mod theme;
mod ui_render;
mod ui_shell;
mod unicode_text;
pub mod vault;

use app::SiloApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    // Check for help first before initializing runtime or GUI
    if args.iter().any(|a| a == "--help" || a == "-h" || a == "help") {
        headless::print_help();
        return Ok(());
    }

    let is_mcp = args.iter().any(|a| a == "--mcp" || a == "-mcp");
    let is_headless = headless::is_headless_invocation(&args);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to initialize Tokio runtime");

    if is_mcp {
        rt.block_on(mcp::run_mcp_server());
        return Ok(());
    }

    if is_headless {
        let code = rt.block_on(headless::run_headless(args));
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }

    let handle = rt.handle().clone();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 840.0])
            .with_min_inner_size([820.0, 520.0])
            .with_app_id("silo")
            .with_title("Silo"),
        vsync: false,
        ..Default::default()
    };

    eframe::run_native(
        "Silo",
        native_options,
        Box::new(move |cc| Ok(Box::new(SiloApp::new(cc, handle)))),
    )
}
