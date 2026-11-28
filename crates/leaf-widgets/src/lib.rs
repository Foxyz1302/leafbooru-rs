//! Reusable GPUI + gpui-kit widgets shared by all leaf media apps.
//!
//! Each module is behind a feature so the modules can be built (and worked on)
//! independently. Default features enable all of them.

#[cfg(feature = "waterfall")]
pub mod waterfall;
#[cfg(feature = "pager")]
pub mod pager;
#[cfg(feature = "zoom")]
pub mod zoomable;
#[cfg(feature = "video")]
pub mod video_controls;

#[cfg(feature = "waterfall")]
pub use waterfall::{GridEvent, GridLayoutMode, TileItem, TileState, TileTagBadge, TileTagKind, WaterfallGrid};
#[cfg(feature = "pager")]
pub use pager::{PagerPhase, PagerState};
#[cfg(feature = "zoom")]
pub use zoomable::ZoomState;
