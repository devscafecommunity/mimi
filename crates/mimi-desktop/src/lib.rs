//! mimi-desktop: a conversation with MiMi's model in a window.
//!
//! The window is the `mimi repl` conversation with a face: the same models, the same
//! configuration and environment variables, the same memories.

mod app;
mod brain;
mod style;
mod tools;
mod view;

use std::sync::Arc;

pub use app::{App, Message};
pub use brain::{Brain, Event, Mimi, Status, Turn};
pub use tools::PlayControl;

/// Opens the window on `brain` and runs until it is closed. With an `opening` message
/// the conversation starts with it.
pub fn run(brain: Arc<dyn Brain>, opening: Option<String>) -> iced::Result {
    let boot = move || App::boot(brain.clone(), opening.clone());
    iced::application(boot, App::update, App::view)
        .title("MiMi")
        .theme(App::theme)
        .subscription(App::subscription)
        .window_size((980.0, 760.0))
        .antialiasing(true)
        .run()
}
