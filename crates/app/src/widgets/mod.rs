//! Widgets shared by every module page. Page layouts live in Blueprint
//! (`data/ui/stable/`); margins in `data/style.css`.

pub mod battery_chart;
pub mod graph;
pub mod page_frame;
pub mod rows;
pub mod sensor_group;
pub mod sensor_names;
pub mod series;

pub use battery_chart::BatteryChart;
pub use graph::{Graph, Scale};
pub use page_frame::PageFrame;
pub use rows::{set_label, set_subtitle, text_row};
pub use sensor_group::SensorGroup;
