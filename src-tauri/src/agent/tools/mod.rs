//! # Agent Tools Module
//!
//! This module contains all the tool implementations for the Juno AI Computer Use Agent.
//!
//! ## Module Structure:
//! - `desktop_tools`: Cross-platform desktop automation tools (screenshot, mouse, keyboard, UI elements)
//! - `browser_tools`: Web browser automation and interaction tools
//! - `browser_controller`: Low-level browser control and management
//! - `basic_tools`: Core system tools (file operations, terminal commands)
//! - `anthropic_computer_use`: Full Anthropic Computer Use API implementation with 17 actions
//! - `timer_tools`: Screen and file monitors that can start a turn on their own
//! - `tool_config`: Tool configuration and category management system
//! - `enhanced_coding_tools`: Advanced development and coding assistance tools
//! - `cursor_integration`: Integration with Cursor IDE for development workflows
//! - `mcp_integration`: Model Context Protocol (MCP) server integration for extensibility
//! - `self_awareness_tools`: Self-building and introspection capabilities (debug mode only)
//! - `display_info_tools`: Screen resolution and display information without screenshots

//! - `tool_mapping`: Tool mapping service for centralized tool categorization
//! - `ui_token_selector`: UI-Guided Visual Token Selection for 33% computational cost reduction
//!
//! ## Usage
//! Tools are registered with the `LocalToolProvider` and made available to AI agents.
//! Each module exports registration functions and relevant types.

pub mod accessibility_tools; // Native macOS accessibility tools for element-level interaction
pub mod anthropic_computer_use; // Add the new Anthropic Computer Use tools
pub mod ax_targeting; // Accessibility-first targeting: element listing, working window, window pictures
pub mod basic_tools; // Ensure basic_tools is declared
pub mod browser_controller;
pub mod browser_tools;
pub mod collaborative_ai; // Advanced Collaborative AI System Design from ComfyBench research
pub mod composio; // The one place that knows Composio: server config, connect flow, app records
pub mod cursor_integration;
pub mod desktop_tools;
pub mod display_info_tools; // Screen resolution and display information tools
pub mod enhanced_coding_tools;
pub mod enhanced_visual_reasoning;
pub mod exploration_reasoning; // Exploration-Then-Reasoning Paradigm from GUI-Xplore research
pub mod image_tools; // Image generate + edit tools (LAC-4206; LAC-4204 extends)
pub mod mac_apps; // Reminders, Calendar and Contacts through EventKit and Contacts
pub mod mcp_integration;
pub mod mcp_oauth; // Generic OAuth for remote MCP servers: discovery, DCR, PKCE, Keychain
pub mod path_security; // Shared canonicalization + workspace-boundary enforcement for file tools
pub mod permission_policy; // The one decision: does this action need asking, and what do we call it
pub mod safari_tools; // Native Safari DOM automation with AppleScript injection
pub mod self_awareness_tools; // Self-building and introspection capabilities
pub mod settings_claim; // Warns when a reply claims a settings change no `settings` call made (LAC-10138)
pub mod settings_tool; // The agent drives its own Settings window (list, get, set, open, highlight)
                       // pub mod self_improvement; // Research-backed autonomous code generation system - TODO: Fix module not found

pub mod risk_classifier; // Automatic risk level classification for tool approval gating
pub mod schedule_tools; // User-facing scheduled automations (cron-based agent tasks)
pub mod timer_tools; // Screen and file monitors
pub mod tool_config; // Configuration and category management for all tools
pub mod tool_mapping; // Add tool mapping service
pub mod tool_versioning; // API versioning and compatibility management
pub mod universal_block_parser; // Universal Block Parsing (UBP) system from SpiritSight Agent research // Enhanced Visual Reasoning System from CVPR 2025 research
pub mod visible_windows; // Lightweight on-screen window enumeration via CGWindowListCopyWindowInfo

pub use accessibility_tools::{AccessibilityElement, AccessibilityTools}; // Export accessibility tools
pub use basic_tools::*; // Export functions from basic_tools
pub use browser_controller::BrowserController;
pub use browser_tools::get_browser_tool_definitions;
pub use collaborative_ai::{
    CollaborativeAIDesigner, ComplexityLevel, SystemRequirements, WorkflowDesignResult,
}; // Export collaborative AI components
pub use enhanced_visual_reasoning::{
    ReasoningContext, SceneUnderstanding, VisualReasoningEngine, VisualReasoningResult,
};
pub use exploration_reasoning::{ExplorationConfig, ExplorationEngine, ExplorationResult}; // Export exploration-reasoning components
pub use mcp_integration::{MCPManager, MCPServerConfig, MCPServerStatus, MCPToolInfo};
pub use safari_tools::{get_safari_tool_definitions, get_safari_tools, SafariTools}; // Export Safari tools
pub use self_awareness_tools::register_self_awareness_tools; // Export self-awareness tool registration
                                                             // pub use self_improvement::*; // Export self-improvement types and functions - TODO: Fix module not found

pub use image_tools::register_image_tools; // Export image tool registration (LAC-4206)
pub use schedule_tools::register_schedule_tools; // Export scheduled automation tool registration
pub use timer_tools::{register_timer_tools, TimerManager, TimerTask}; // Monitor registration and types
pub use tool_config::{ToolCategory, ToolConfig, ToolConfigManager}; // Export tool configuration types
pub use tool_mapping::ToolMappingService; // Export centralized tool mapping service // Export enhanced visual reasoning components
