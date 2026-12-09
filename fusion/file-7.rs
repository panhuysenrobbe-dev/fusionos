#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/apps.rs"]
mod apps;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/webapp.rs"]
mod webapp;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../ui/font_ui.rs"]
mod font;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/shell.rs"]
mod shell;
#[cfg(any(feature = "shell-ui", feature = "demo-input"))]
#[path = "../../platform/ui.rs"]
mod ui;