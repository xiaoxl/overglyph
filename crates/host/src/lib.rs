//! 本机服务，和界面库无关：
//!
//! - [`dirs`]：设置、数据、缓存放在哪；
//! - [`files`]：写到一半断电也不损坏的写文件；
//! - [`state`]：程序自己记的状态（窗口大小、最近打开的文件）；
//! - [`journal`]：诊断日志和崩溃记录。
//! - [`tools`]：外部工具在哪里，启动时都用同一个；
//! - [`urgency`]：编译用的程序该有多急。
//!
//! 改自 bg-kit 的 `bg_host`（xiaoxl/bg-kit 2d7a6c8）；只留下我们需要的部分。

pub mod dirs;
pub mod files;
pub mod journal;
pub mod process;
pub mod state;
pub mod tools;
pub mod urgency;
