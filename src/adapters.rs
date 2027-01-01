//! Connects the app to everything outside it. The window in [`ui`] drives the
//! app, and the others implement the traits in [`crate::application::ports`].
//! Adapters don't depend on each other; `main` puts them together.

pub mod desktop;
pub mod disk;
// Like `sqlite`, it's compiled even when unused.
#[cfg_attr(feature = "mock", allow(dead_code))]
pub mod gemini;
#[cfg_attr(feature = "mock", allow(dead_code))]
pub mod instance;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
// Compiled even when unused, as its dependencies can't be left out.
#[cfg_attr(feature = "mock", allow(dead_code))]
pub mod sqlite;
pub mod tray;
pub mod ui;
