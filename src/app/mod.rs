//! Desktop application: window state, background worker and egui views.
//!
//! The window itself is a thin shell. [`controller`] owns every decision, so
//! the download flow can be tested without a display or a real engine, and
//! [`service`] keeps verification, format lookup, queue ticking and shutdown
//! away from the frame loop.

pub mod controller;
pub mod dependencies;
pub mod service;
pub mod settings;
pub mod storage;
mod timeline;
pub mod view;
