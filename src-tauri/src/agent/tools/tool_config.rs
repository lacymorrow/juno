//! Tool configuration management for all agent tools.
//! Handles categorization, enablement controls, persistence, and MCP server integration.
//! Used by: Agent initialization and settings management for tool control.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use tracing::info;

// Import tool name constants
use crate::constants::agent::tool_names;

// Re-export MCP types for convenience
pub use super::mcp_integration::{MCPServerConfig, MCPServerStatus, MCPToolInfo};

// Add centralized settings support
use crate::settings::{
    MCPServerConfig as SettingsMCPServerConfig, ToolConfig as SettingsToolConfig, ToolSettings,
};

/// Tool category definitions for organizing tools by functionality.
/// Used by: Settings UI and tool management for logical grouping.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCategory {
    /// Official Anthropic Computer Use tools (screenshot, mouse, keyboard, etc.)
    AnthropicComputerUse,
    /// Desktop automation tools (applications, system control)
    Desktop,
    /// Browser automation and web interaction tools
    Browser,
    /// Timer and scheduling tools
    Timer,
    /// Basic file and text manipulation tools
    Basic,
    /// Mac apps the Mac already syncs: Reminders, Calendar, Contacts
    MacApps,
    /// MCP (Model Context Protocol) tools from external servers
    MCP,
}

impl ToolCategory {
    /// Returns the human-readable display name for the category.
    /// Used by: Settings UI for category labels and display.
    pub fn display_name(&self) -> &'static str {
        match self {
            ToolCategory::AnthropicComputerUse => "Anthropic Computer Use",
            ToolCategory::Desktop => "Desktop Automation",
            ToolCategory::Browser => "Browser Tools",
            ToolCategory::Timer => "Timer & Scheduling",
            ToolCategory::Basic => "Basic Tools",
            ToolCategory::MacApps => "Mac Apps",
            ToolCategory::MCP => "MCP Tools",
        }
    }

    /// Returns a description of what tools are in this category.
    /// Used by: Settings UI for tooltips and help text.
    pub fn description(&self) -> &'static str {
        match self {
            ToolCategory::AnthropicComputerUse => {
                "Official Anthropic Computer Use tools for screen interaction"
            }
            ToolCategory::Desktop => "macOS desktop automation and application control",
            ToolCategory::Browser => "Web browser automation and control",
            ToolCategory::Timer => "Task scheduling and timer management",
            ToolCategory::Basic => "File operations and basic text manipulation",
            ToolCategory::MacApps => {
                "Reminders, Calendar, Contacts, Messages, Mail, Notes, Music, Maps and Shortcuts on this Mac"
            }
            ToolCategory::MCP => "External MCP server tools and integrations",
        }
    }

    /// Returns all available tool categories.
    /// Used by: Settings UI for iterating over all categories.
    pub fn all_categories() -> Vec<ToolCategory> {
        vec![
            ToolCategory::AnthropicComputerUse,
            ToolCategory::Desktop,
            ToolCategory::Browser,
            ToolCategory::Timer,
            ToolCategory::Basic,
            ToolCategory::MacApps,
            ToolCategory::MCP,
        ]
    }
}

/// Configuration for an individual tool.
/// Contains settings for enablement state, category membership, and metadata.
/// Used by: Tool configuration manager and settings UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolConfig {
    pub name: String,
    pub category: ToolCategory,
    pub enabled: bool,
    pub description: Option<String>,
    pub required: bool, // Some tools might be required and cannot be disabled
    pub server_id: Option<String>, // For MCP tools, which server they belong to
}

impl ToolConfig {
    /// Creates a new tool configuration with basic settings.
    /// Used by: Default tool initialization and configuration builders.
    ///
    /// # Arguments
    /// * `name` - Unique tool name
    /// * `category` - Tool category for organization
    /// * `enabled` - Initial enablement state
    pub fn new(name: String, category: ToolCategory, enabled: bool) -> Self {
        Self {
            name,
            category,
            enabled,
            description: None,
            required: false,
            server_id: None,
        }
    }

    /// Creates a new configuration specifically for MCP tools.
    /// Used by: MCP integration when adding tools from external servers.
    ///
    /// # Arguments
    /// * `name` - Tool name (will be prefixed with server name)
    /// * `server_id` - ID of the MCP server providing this tool
    /// * `enabled` - Initial enablement state
    pub fn new_mcp_tool(name: String, server_id: String, enabled: bool) -> Self {
        Self {
            name,
            category: ToolCategory::MCP,
            enabled,
            description: None,
            required: false,
            server_id: Some(server_id),
        }
    }

    /// Adds a description to the tool configuration.
    /// Used by: Configuration builders for documentation purposes.
    pub fn with_description(mut self, description: String) -> Self {
        self.description = Some(description);
        self
    }

    /// Marks the tool as required (cannot be disabled).
    /// Used by: Core system tools that are essential for agent operation.
    pub fn as_required(mut self) -> Self {
        self.required = true;
        self.enabled = true; // Required tools are always enabled
        self
    }
}

/// Manager for tool configurations.
/// Central management system for tool configurations, enablement, and persistence.
/// Used by: Main agent system for tool availability and settings management.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolConfigManager {
    pub tools: HashMap<String, ToolConfig>,
    pub category_enabled: HashMap<ToolCategory, bool>,
    pub mcp_servers: HashMap<String, MCPServerConfig>, // Store MCP server configurations
}

impl Default for ToolConfigManager {
    /// Creates a default tool configuration manager with all standard tools.
    /// Used by: Application initialization when no saved configuration exists.
    fn default() -> Self {
        let mut tools = HashMap::new();
        let mut category_enabled = HashMap::new();

        // Initialize default tool configurations
        Self::add_default_anthropic_tools(&mut tools);
        Self::add_default_desktop_tools(&mut tools);
        Self::add_default_browser_tools(&mut tools);
        Self::add_default_timer_tools(&mut tools);
        Self::add_default_basic_tools(&mut tools);
        Self::add_default_mac_apps_tools(&mut tools);

        // Enable all categories by default
        for category in ToolCategory::all_categories() {
            category_enabled.insert(category, true);
        }

        Self {
            tools,
            category_enabled,
            mcp_servers: HashMap::new(),
        }
    }
}

impl ToolConfigManager {
    /// Create a new tool configuration manager with defaults.
    /// Used by: Application initialization and configuration reset.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load configuration from centralized settings manager.
    /// NEW: Uses centralized settings instead of direct JSON store access.
    /// Used by: Application startup for configuration initialization.
    pub async fn load_from_centralized_settings(
        settings_manager: &crate::settings::manager::SettingsManager,
    ) -> Result<Self, String> {
        let tool_settings = settings_manager.get_tool_settings().await?;
        let config_manager = Self::from_centralized_settings(&tool_settings)?;
        info!("Loaded tool configuration from centralized settings");
        Ok(config_manager)
    }

    /// Save configuration to centralized settings manager.
    /// NEW: Uses centralized settings instead of direct JSON store access.
    /// Used by: Settings UI and application shutdown for persistence.
    pub async fn save_to_centralized_settings(
        &self,
        settings_manager: &crate::settings::manager::SettingsManager,
    ) -> Result<(), String> {
        // Read existing settings to preserve fields that ToolConfigManager doesn't own
        // (e.g., smooth_mouse_movement is a UI setting, not a tool config concern)
        let existing_smooth = settings_manager
            .get_tool_settings()
            .await
            .map(|s| s.smooth_mouse_movement)
            .unwrap_or(true);

        let mut tool_settings = self.to_centralized_settings()?;
        tool_settings.smooth_mouse_movement = existing_smooth;
        settings_manager.set_tool_settings(&tool_settings).await?;
        info!("Saved tool configuration to centralized settings");
        Ok(())
    }

    /// Convert from centralized ToolSettings to ToolConfigManager.
    /// Handles schema differences between the two formats.
    fn from_centralized_settings(settings: &ToolSettings) -> Result<Self, String> {
        let mut tools = HashMap::new();
        let mut category_enabled = HashMap::new();
        let mut mcp_servers = HashMap::new();

        // Convert tools
        for (tool_name, settings_tool_config) in &settings.tools {
            let tool_category = Self::parse_tool_category(&settings_tool_config.category)?;
            let tool_config = ToolConfig {
                name: settings_tool_config.name.clone(),
                category: tool_category,
                enabled: settings_tool_config.enabled,
                description: settings_tool_config.description.clone(),
                required: settings_tool_config.required,
                server_id: None, // Will be populated if it's an MCP tool
            };
            tools.insert(tool_name.clone(), tool_config);
        }

        // Convert category enabled states
        for (category_str, enabled) in &settings.category_enabled {
            let category = Self::parse_tool_category(category_str)?;
            category_enabled.insert(category, *enabled);
        }

        // Convert MCP servers
        for settings_server in &settings.mcp_servers {
            let server_config = MCPServerConfig {
                id: settings_server.id.clone(),
                name: settings_server.name.clone(),
                description: settings_server.description.clone(),
                command: settings_server.command.clone(),
                args: settings_server.args.clone(),
                // Old saved configs carry "" for "no directory"; that is None.
                working_directory: settings_server
                    .working_directory
                    .as_deref()
                    .and_then(super::mcp_integration::normalize_working_directory),
                environment_variables: settings_server.environment_variables.clone(),
                enabled: settings_server.enabled,
                auto_start: settings_server.auto_start,
                timeout_seconds: settings_server.timeout_seconds,
                max_retries: settings_server.max_retries,
                approved: settings_server.approved,
                headers: settings_server.headers.clone(),
                oauth: settings_server.oauth,
                blocked_tools: settings_server.blocked_tools.clone(),
            };
            mcp_servers.insert(settings_server.id.clone(), server_config);
        }

        // Ensure all default tools are present for backwards compatibility
        Self::ensure_default_tools(&mut tools);

        // Ensure all categories are represented
        for category in ToolCategory::all_categories() {
            category_enabled.entry(category).or_insert(true);
        }

        Ok(Self {
            tools,
            category_enabled,
            mcp_servers,
        })
    }

    /// Convert from ToolConfigManager to centralized ToolSettings.
    /// Handles schema differences between the two formats.
    ///
    /// WARNING: This only populates fields owned by ToolConfigManager (tools, categories, MCP servers).
    /// Fields owned by other subsystems (e.g., `smooth_mouse_movement`) get default values.
    /// Callers MUST use `save_to_centralized_settings()` which preserves existing values
    /// via read-modify-write. Do NOT call this directly and save the result.
    fn to_centralized_settings(&self) -> Result<ToolSettings, String> {
        let mut tools = HashMap::new();
        let mut category_enabled = HashMap::new();
        let mut mcp_servers = Vec::new();

        // Convert tools
        for (tool_name, tool_config) in &self.tools {
            let settings_tool_config = SettingsToolConfig {
                name: tool_config.name.clone(),
                category: Self::format_tool_category(&tool_config.category),
                enabled: tool_config.enabled,
                description: tool_config.description.clone(),
                required: tool_config.required,
            };
            tools.insert(tool_name.clone(), settings_tool_config);
        }

        // Convert category enabled states
        for (category, enabled) in &self.category_enabled {
            category_enabled.insert(Self::format_tool_category(category), *enabled);
        }

        // Convert MCP servers
        for server_config in self.mcp_servers.values() {
            let settings_server = SettingsMCPServerConfig {
                id: server_config.id.clone(),
                name: server_config.name.clone(),
                description: server_config.description.clone(),
                command: server_config.command.clone(),
                args: server_config.args.clone(),
                working_directory: server_config
                    .working_directory
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string()),
                environment_variables: server_config.environment_variables.clone(),
                enabled: server_config.enabled,
                auto_start: server_config.auto_start,
                timeout_seconds: server_config.timeout_seconds,
                max_retries: server_config.max_retries,
                approved: server_config.approved,
                headers: server_config.headers.clone(),
                oauth: server_config.oauth,
                blocked_tools: server_config.blocked_tools.clone(),
            };
            mcp_servers.push(settings_server);
        }

        Ok(ToolSettings {
            tools,
            category_enabled,
            mcp_servers,
            smooth_mouse_movement: true, // Default to true — callers should preserve existing value when updating
        })
    }

    /// Parse tool category string into ToolCategory enum.
    pub fn parse_tool_category(category_str: &str) -> Result<ToolCategory, String> {
        match category_str {
            "AnthropicComputerUse" => Ok(ToolCategory::AnthropicComputerUse),
            "Desktop" => Ok(ToolCategory::Desktop),
            "Browser" => Ok(ToolCategory::Browser),
            "Timer" => Ok(ToolCategory::Timer),
            "Basic" => Ok(ToolCategory::Basic),
            "MacApps" => Ok(ToolCategory::MacApps),
            "MCP" => Ok(ToolCategory::MCP),
            _ => Err(format!("Unknown tool category: {}", category_str)),
        }
    }

    /// Format tool category enum into string.
    pub fn format_tool_category(category: &ToolCategory) -> String {
        match category {
            ToolCategory::AnthropicComputerUse => "AnthropicComputerUse".to_string(),
            ToolCategory::Desktop => "Desktop".to_string(),
            ToolCategory::Browser => "Browser".to_string(),
            ToolCategory::Timer => "Timer".to_string(),
            ToolCategory::Basic => "Basic".to_string(),
            ToolCategory::MacApps => "MacApps".to_string(),
            ToolCategory::MCP => "MCP".to_string(),
        }
    }

    /// Check if a tool is enabled.
    /// Checks both individual tool setting and category enablement state.
    /// Used by: Agent tool execution system for availability decisions.
    ///
    /// # Arguments
    /// * `tool_name` - Name of the tool to check
    pub fn is_tool_enabled(&self, tool_name: &str) -> bool {
        if let Some(tool_config) = self.tools.get(tool_name) {
            if tool_config.required {
                tracing::debug!("Tool '{}' is required and always enabled", tool_name);
                return true; // Required tools are always enabled
            }

            // Check both tool-specific and category-wide settings
            let category_enabled = self
                .category_enabled
                .get(&tool_config.category)
                .unwrap_or(&true);
            let result = tool_config.enabled && *category_enabled;
            tracing::debug!(
                "Tool '{}' enabled check: tool_enabled={}, category_enabled={}, result={}",
                tool_name,
                tool_config.enabled,
                category_enabled,
                result
            );
            result
        } else {
            // Unknown/unconfigured tools are allowed by default.
            // Tools are permitted unless explicitly disabled in config.
            tracing::warn!("Tool '{}' is unconfigured, allowing by default — add to config to control enablement", tool_name);
            true
        }
    }

    /// Enable or disable a specific tool.
    /// Changes enablement state with protection against disabling required tools.
    /// Used by: Settings UI for individual tool management.
    ///
    /// # Arguments
    /// * `tool_name` - Name of the tool to modify
    /// * `enabled` - New enablement state
    pub fn set_tool_enabled(&mut self, tool_name: &str, enabled: bool) {
        if let Some(tool_config) = self.tools.get_mut(tool_name) {
            if !tool_config.required || enabled {
                tool_config.enabled = enabled;
            }
        }
    }

    /// Turn every tool on, or every tool that can be turned off, off.
    ///
    /// Required tools stay on either way: they are the ones the agent cannot
    /// work without, which is why the switch beside them is greyed out. A
    /// "disable all" that quietly broke the agent would be a trap, so this
    /// draws the same line the individual switches do.
    ///
    /// Categories move with their tools, because a tool left enabled inside a
    /// disabled category is still off, and a person who pressed "enable all"
    /// and got nothing would be right to call that broken.
    pub fn set_all_tools_enabled(&mut self, enabled: bool) {
        for tool in self.tools.values_mut() {
            if enabled || !tool.required {
                tool.enabled = enabled;
            }
        }
        for category_enabled in self.category_enabled.values_mut() {
            *category_enabled = enabled;
        }
    }

    /// Enable or disable an entire category of tools.
    /// Changes enablement state for all tools in a category.
    /// Used by: Settings UI for category-level management.
    ///
    /// # Arguments
    /// * `category` - Category to modify
    /// * `enabled` - New enablement state
    pub fn set_category_enabled(&mut self, category: &ToolCategory, enabled: bool) {
        // Don't disable categories with required tools
        if !enabled {
            let has_required = self
                .tools
                .iter()
                .any(|(_, config)| config.category == *category && config.required);
            if has_required {
                return;
            }
        }
        self.category_enabled.insert(category.clone(), enabled);
    }

    /// Get all tools in a category.
    /// Returns all tool configurations belonging to the specified category.
    /// Used by: Settings UI for category-specific display.
    ///
    /// # Arguments
    /// * `category` - Category to filter by
    pub fn get_tools_by_category(&self, category: &ToolCategory) -> Vec<&ToolConfig> {
        self.tools
            .values()
            .filter(|config| config.category == *category)
            .collect()
    }

    /// Get all enabled tools.
    /// Returns all tool configurations that are currently enabled.
    /// Used by: Tool discovery and agent initialization.
    pub fn get_enabled_tools(&self) -> Vec<&ToolConfig> {
        self.tools
            .iter()
            .filter(|(name, _)| self.is_tool_enabled(name))
            .map(|(_, config)| config)
            .collect()
    }

    /// Get tool configuration by name.
    /// Used by: Settings UI and configuration queries.
    ///
    /// # Arguments
    /// * `tool_name` - Name of the tool to retrieve
    pub fn get_tool_config(&self, tool_name: &str) -> Option<ToolConfig> {
        self.tools.get(tool_name).cloned()
    }

    /// Add or update a tool configuration.
    /// Used by: MCP integration and dynamic tool registration.
    ///
    /// # Arguments
    /// * `config` - Tool configuration to add or update
    pub fn add_tool_config(&mut self, config: ToolConfig) {
        self.tools.insert(config.name.clone(), config);
    }

    /// Get enabled tool names.
    /// Returns a list of names for all currently enabled tools.
    /// Used by: Agent system for building available tool lists.
    pub fn get_enabled_tool_names(&self) -> Vec<String> {
        self.tools
            .iter()
            .filter(|(name, _)| self.is_tool_enabled(name))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Reset configuration to defaults.
    /// Resets all tool configurations to default values while preserving MCP servers.
    /// Used by: Settings UI reset functionality.
    pub fn reset_to_defaults(&mut self) {
        let new_config = Self {
            mcp_servers: self.mcp_servers.clone(),
            ..Default::default()
        };

        *self = new_config;
    }

    /// * `server_id` - ID of the server to modify
    /// * `enabled` - New enablement state
    pub fn set_mcp_server_enabled(&mut self, server_id: &str, enabled: bool) {
        if let Some(server_config) = self.mcp_servers.get_mut(server_id) {
            server_config.enabled = enabled;
        }
    }

    // Default tool initialization methods

    /// Initializes default Anthropic Computer Use tools
    ///
    /// Used by: Default configuration creation
    fn add_default_anthropic_tools(tools: &mut HashMap<String, ToolConfig>) {
        let anthropic_tools = vec![
            (
                tool_names::COMPUTER,
                "Use mouse and keyboard to interact with computer, and take screenshots",
            ),
            (
                tool_names::ACCESSIBILITY_INTERFACE,
                "Use macOS accessibility APIs for precise UI interaction (preferred method)",
            ),
            (
                tool_names::STR_REPLACE_BASED_EDIT_TOOL,
                "Create, view, and edit files with precise text operations",
            ),
            (
                tool_names::BASH,
                "Execute bash commands and shell operations",
            ),
            (
                tool_names::SCREENSHOT,
                "Take a screenshot of the current screen",
            ),
            (tool_names::LEFT_CLICK, "Click on screen coordinates"),
            (tool_names::TYPE, "Type text into the focused application"),
            (tool_names::KEY, "Press keyboard keys and combinations"),
            (tool_names::SCROLL, "Scroll in a direction"),
            (tool_names::WAIT, "Wait for a specified duration"),
            (tool_names::MOUSE_MOVE, "Move mouse to coordinates"),
            (
                tool_names::LEFT_CLICK_DRAG,
                "Drag from one coordinate to another",
            ),
        ];

        // Essential tools that are required for core functionality
        let essential_tools = [
            tool_names::COMPUTER,
            tool_names::SCREENSHOT,
            tool_names::BASH,
        ];

        for (name, description) in anthropic_tools {
            let mut config =
                ToolConfig::new(name.to_string(), ToolCategory::AnthropicComputerUse, true)
                    .with_description(description.to_string());

            // Only mark essential tools as required
            if essential_tools.contains(&name) {
                config = config.as_required();
            }

            tools.insert(name.to_string(), config);
        }
    }

    /// Initializes default desktop automation tools
    ///
    /// Used by: Default configuration creation
    fn add_default_desktop_tools(tools: &mut HashMap<String, ToolConfig>) {
        let desktop_tools = vec![
            (
                tool_names::LAUNCH_APPLICATION,
                "Launch applications by name",
            ),
            (
                tool_names::GET_RUNNING_APPLICATIONS,
                "List currently running applications",
            ),
            (tool_names::FOCUS_APPLICATION, "Bring application to front"),
            (tool_names::QUIT_APPLICATION, "Quit an application"),
            (tool_names::GET_SYSTEM_INFO, "Get system information"),
            (tool_names::MANAGE_AUDIO, "Control system audio settings"),
        ];

        for (name, description) in desktop_tools {
            let config = ToolConfig::new(name.to_string(), ToolCategory::Desktop, true)
                .with_description(description.to_string());

            tools.insert(name.to_string(), config);
        }
    }

    /// Initializes the default Mac app tools (Reminders, Calendar, Contacts).
    ///
    /// The names and descriptions come from the one catalog in
    /// `agent::tools::mac_apps`, so this list cannot drift from what is registered.
    ///
    /// Used by: Default configuration creation
    fn add_default_mac_apps_tools(tools: &mut HashMap<String, ToolConfig>) {
        for definition in crate::agent::tools::mac_apps::tool_definitions() {
            let config = ToolConfig::new(definition.name.clone(), ToolCategory::MacApps, true)
                .with_description(definition.description.clone());
            tools.insert(definition.name, config);
        }
    }

    /// Initializes default browser automation tools
    ///
    /// Used by: Default configuration creation
    fn add_default_browser_tools(tools: &mut HashMap<String, ToolConfig>) {
        let browser_tools = vec![
            (tool_names::BROWSER_NAVIGATE, "Open a web page"),
            (
                tool_names::BROWSER_EXTRACT_CONTENT,
                "Read text and links off the open page",
            ),
            (
                tool_names::BROWSER_INTERACT,
                "Click, type, choose, and scroll on the open page",
            ),
            (
                tool_names::BROWSER_GET_CURRENT_URL,
                "Check which page is open",
            ),
            (tool_names::BROWSER_SCREENSHOT, "Take browser screenshots"),
        ];

        // Safari tools (specialized Safari automation - disabled by default)
        let safari_tools = vec![
            (
                tool_names::SAFARI_EXTRACT_DOM,
                "Extract DOM from current Safari tab using JavaScript injection",
            ),
            (
                tool_names::SAFARI_CLICK_ELEMENT,
                "Click DOM elements in Safari by ID using JavaScript injection",
            ),
            (
                tool_names::SAFARI_TYPE_TEXT,
                "Type text in Safari forms using JavaScript injection",
            ),
            (tool_names::SAFARI_GET_URL, "Get current Safari tab URL"),
            (
                tool_names::SAFARI_NAVIGATE,
                "Navigate Safari to specified URL",
            ),
            (
                tool_names::SAFARI_LIST_CLICKABLE_ELEMENTS,
                "List clickable elements in Safari",
            ),
            (
                tool_names::SAFARI_EXECUTE_JAVASCRIPT,
                "Execute custom JavaScript in Safari",
            ),
            (tool_names::SAFARI_CLEAR_CACHE, "Clear Safari browser cache"),
        ];

        // Add standard browser tools (enabled by default)
        for (name, description) in browser_tools {
            let config = ToolConfig::new(name.to_string(), ToolCategory::Browser, true)
                .with_description(description.to_string());

            tools.insert(name.to_string(), config);
        }

        // Add Safari tools (disabled by default since they're specialized)
        for (name, description) in safari_tools {
            let config = ToolConfig::new(
                name.to_string(),
                ToolCategory::Browser,
                false, // Disabled by default - users can enable if needed
            )
            .with_description(description.to_string());

            tools.insert(name.to_string(), config);
        }
    }

    /// Initializes default monitor tools
    ///
    /// This list is the set `register_timer_tools` actually registers. It used
    /// to also name `create_timer` and `timer_status`, which were never
    /// registered as tools and went with Juno's own timers.
    ///
    /// Used by: Default configuration creation
    fn add_default_timer_tools(tools: &mut HashMap<String, ToolConfig>) {
        let timer_tools = vec![
            (
                tool_names::SET_SCREEN_MONITOR,
                "Watch a screen region for changes",
            ),
            (tool_names::SET_FILE_MONITOR, "Watch a file for changes"),
            (tool_names::LIST_TIMERS, "List armed monitors"),
            (tool_names::CANCEL_TIMER, "Cancel an armed monitor"),
        ];

        for (name, description) in timer_tools {
            let config = ToolConfig::new(name.to_string(), ToolCategory::Timer, true)
                .with_description(description.to_string());

            tools.insert(name.to_string(), config);
        }
    }

    /// Initializes default basic file and text tools
    ///
    /// Used by: Default configuration creation
    fn add_default_basic_tools(tools: &mut HashMap<String, ToolConfig>) {
        let basic_tools = vec![
            (tool_names::READ_FILE, "Read file contents"),
            (tool_names::WRITE_FILE, "Write content to file"),
            (tool_names::LIST_DIRECTORY, "List directory contents"),
            (tool_names::CREATE_DIRECTORY, "Create directories"),
            (tool_names::DELETE_FILE, "Delete files"),
            (tool_names::TEXT_EDITOR_EDIT, "Edit text files"),
            (tool_names::EXECUTE_SHELL_COMMAND, "Execute shell commands"),
        ];

        for (name, description) in basic_tools {
            let config = ToolConfig::new(name.to_string(), ToolCategory::Basic, true)
                .with_description(description.to_string());

            tools.insert(name.to_string(), config);
        }
    }

    /// Ensure all default tools are present (for backwards compatibility)
    ///
    /// Adds any missing default tools to existing configurations to handle
    /// configuration file upgrades and new tool additions.
    ///
    /// Used by: Configuration loading for backwards compatibility
    fn ensure_default_tools(tools: &mut HashMap<String, ToolConfig>) {
        let mut default_tools = HashMap::new();
        Self::add_default_anthropic_tools(&mut default_tools);
        Self::add_default_desktop_tools(&mut default_tools);
        Self::add_default_browser_tools(&mut default_tools);
        Self::add_default_timer_tools(&mut default_tools);
        Self::add_default_basic_tools(&mut default_tools);
        Self::add_default_mac_apps_tools(&mut default_tools);

        // Add missing default tools
        for (name, config) in default_tools {
            tools.entry(name).or_insert(config);
        }
    }

    // MCP Server Management Methods

    /// Add an MCP server configuration.
    /// Used by: MCP integration and settings UI for server management.
    ///
    /// # Arguments
    /// * `config` - MCP server configuration to add
    ///
    /// A new server is never approved, whatever the config says: approval is
    /// only ever given by [`Self::approve_mcp_server`].
    pub fn add_mcp_server(&mut self, mut config: MCPServerConfig) {
        config.approved = false;
        self.mcp_servers.insert(config.id.clone(), config);
    }

    /// Remove an MCP server configuration.
    /// Removes server configuration and all associated tools.
    /// Used by: Settings UI for server removal.
    ///
    /// # Arguments
    /// * `server_id` - ID of the server to remove
    pub fn remove_mcp_server(&mut self, server_id: &str) {
        self.mcp_servers.remove(server_id);

        // Also remove all tools from this server
        self.tools.retain(|_, tool_config| {
            tool_config.server_id.as_ref() != Some(&server_id.to_string())
        });
    }

    /// Get all MCP server configurations.
    /// Used by: Settings UI for server list display.
    pub fn get_mcp_servers(&self) -> Vec<MCPServerConfig> {
        self.mcp_servers.values().cloned().collect()
    }

    /// Get MCP server configuration by ID.
    /// Used by: MCP integration for server management.
    ///
    /// # Arguments
    /// * `server_id` - ID of the server to retrieve
    pub fn get_mcp_server(&self, server_id: &str) -> Option<MCPServerConfig> {
        self.mcp_servers.get(server_id).cloned()
    }

    /// Update MCP server configuration.
    /// Used by: Settings UI for server configuration changes.
    ///
    /// # Arguments
    /// * `config` - Updated server configuration
    ///
    /// The approval carries over only while the server would spawn exactly the
    /// process that was approved. Change the command, its arguments, its
    /// environment or its directory and it has to be approved again; the
    /// `approved` flag on the incoming config is never trusted.
    pub fn update_mcp_server(&mut self, mut config: MCPServerConfig) {
        config.approved = self
            .mcp_servers
            .get(&config.id)
            .is_some_and(|old| old.approved && old.spawns_same_process(&config));
        self.mcp_servers.insert(config.id.clone(), config);
    }

    /// Approve an MCP server (by name) to spawn its configured command.
    /// Returns true if a matching server was found. This is the persisted half
    /// of the explicit spawn-approval gate (2026-09 security audit).
    ///
    /// # Arguments
    /// * `server_name` - Name of the server to approve
    pub fn approve_mcp_server(&mut self, server_name: &str) -> bool {
        let mut found = false;
        for config in self.mcp_servers.values_mut() {
            if config.name == server_name {
                config.approved = true;
                found = true;
            }
        }
        found
    }

    /// Add tools from an MCP server
    ///
    /// Creates tool configurations for all tools discovered from an MCP server.
    ///
    /// Used by: MCP integration when server tools are discovered
    ///
    /// # Arguments
    /// * `server_id` - ID of the server providing the tools
    /// * `tools` - List of discovered tools from the server
    pub fn add_mcp_tools(&mut self, server_id: &str, tools: Vec<MCPToolInfo>) {
        for tool_info in tools {
            // A tool the person already switched off stays off when it is rediscovered.
            let enabled = self
                .tools
                .get(&tool_info.tool_definition.name)
                .map_or(tool_info.enabled, |known| known.enabled);
            let tool_config = ToolConfig::new_mcp_tool(
                tool_info.tool_definition.name.clone(),
                server_id.to_string(),
                enabled,
            )
            .with_description(tool_info.tool_definition.description);

            self.add_tool_config(tool_config);
        }
    }

    /// Get all MCP tools for a specific server
    ///
    /// Used by: Settings UI for server-specific tool display
    ///
    /// # Arguments
    /// * `server_id` - ID of the server to filter by
    pub fn get_mcp_tools_for_server(&self, server_id: &str) -> Vec<&ToolConfig> {
        self.tools
            .values()
            .filter(|config| {
                config.category == ToolCategory::MCP
                    && config.server_id.as_ref() == Some(&server_id.to_string())
            })
            .collect()
    }

    /// Check if an MCP server is enabled
    ///
    /// Used by: MCP integration for server management decisions
    ///
    /// # Arguments
    /// * `server_id` - ID of the server to check
    pub fn is_mcp_server_enabled(&self, server_id: &str) -> bool {
        self.mcp_servers
            .get(server_id)
            .map(|config| config.enabled)
            .unwrap_or(false)
    }
}

/// Load tool configuration from centralized settings
/// NEW: Uses centralized settings instead of direct JSON store access.
/// Used by: Application startup for configuration initialization
///
/// # Arguments
/// * `settings_manager` - Centralized settings manager
/// * `state` - Application state containing tool config manager
pub async fn load_tool_config_from_centralized_settings(
    settings_manager: &crate::settings::manager::SettingsManager,
    state: &crate::state::AppState,
) -> Result<(), String> {
    let loaded_config = ToolConfigManager::load_from_centralized_settings(settings_manager).await?;

    let mut config_guard = state.tool_config_manager.lock().await;
    *config_guard = loaded_config;

    info!("Loaded tool configuration from centralized settings on startup");
    Ok(())
}

/// Save tool configuration to centralized settings
/// NEW: Uses centralized settings instead of direct JSON store access.
/// Used by: Application shutdown and settings changes for persistence
///
/// # Arguments
/// * `settings_manager` - Centralized settings manager
/// * `state` - Application state containing tool config manager
pub async fn save_tool_config_to_centralized_settings(
    settings_manager: &crate::settings::manager::SettingsManager,
    state: &crate::state::AppState,
) -> Result<(), String> {
    let config_guard = state.tool_config_manager.lock().await;
    config_guard
        .save_to_centralized_settings(settings_manager)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_all_leaves_the_tools_the_agent_cannot_work_without() {
        let mut manager = ToolConfigManager::default();
        manager.set_all_tools_enabled(false);

        let required: Vec<&ToolConfig> = manager.tools.values().filter(|t| t.required).collect();
        assert!(
            !required.is_empty(),
            "the fixture proves nothing if no tool is required"
        );
        for tool in required {
            assert!(
                tool.enabled,
                "{} is required, so disable-all must not switch it off",
                tool.name
            );
        }
        assert!(
            manager.tools.values().any(|t| !t.enabled),
            "everything optional should be off"
        );
    }

    #[test]
    fn enable_all_turns_the_categories_on_too() {
        // A tool left enabled inside a disabled category is still off, so an
        // "enable all" that skipped categories would visibly do nothing.
        let mut manager = ToolConfigManager::default();
        manager.set_all_tools_enabled(false);
        manager.set_all_tools_enabled(true);

        assert!(manager.tools.values().all(|t| t.enabled));
        assert!(manager.category_enabled.values().all(|enabled| *enabled));
    }

    fn approved_server(command: &str) -> MCPServerConfig {
        let mut config = MCPServerConfig::new("files".to_string(), command.to_string(), vec![]);
        config.approved = true;
        config
    }

    #[test]
    fn rediscovering_a_tool_keeps_it_switched_off() {
        let mut manager = ToolConfigManager::default();
        let info = || MCPToolInfo {
            server_id: "s".to_string(),
            server_name: "files".to_string(),
            tool_definition: crate::agent::core::ToolDefinition {
                name: "files_read".to_string(),
                description: "read".to_string(),
                input_schema: serde_json::json!({}),
                api_type: None,
                beta_flag: None,
            },
            enabled: true,
        };
        manager.add_mcp_tools("s", vec![info()]);
        manager.set_tool_enabled("files_read", false);
        manager.add_mcp_tools("s", vec![info()]);
        assert!(!manager
            .get_tool_config("files_read")
            .is_some_and(|t| t.enabled));
    }

    #[test]
    fn set_mcp_server_enabled_round_trips() {
        let mut manager = ToolConfigManager::default();
        let config = MCPServerConfig::new("files".to_string(), "npx".to_string(), vec![]);
        let id = config.id.clone();
        manager.add_mcp_server(config);
        manager.set_mcp_server_enabled(&id, false);
        assert!(manager.get_mcp_server(&id).is_some_and(|c| !c.enabled));
        manager.set_mcp_server_enabled(&id, true);
        assert!(manager.get_mcp_server(&id).is_some_and(|c| c.enabled));
    }

    #[test]
    fn a_new_mcp_server_never_arrives_approved() {
        // The spawn gate is the person's answer. A config that says
        // `approved: true` about itself is not that answer.
        let mut manager = ToolConfigManager::default();
        let config = approved_server("npx");
        let id = config.id.clone();
        manager.add_mcp_server(config);

        let stored = manager
            .get_mcp_server(&id)
            .unwrap_or_else(|| panic!("server was not stored"));
        assert!(!stored.approved);
    }

    #[test]
    fn an_edit_that_changes_the_command_needs_approving_again() {
        let mut manager = ToolConfigManager::default();
        let config = MCPServerConfig::new("files".to_string(), "npx".to_string(), vec![]);
        let id = config.id.clone();
        manager.add_mcp_server(config.clone());
        assert!(manager.approve_mcp_server("files"));

        let mut edited = config;
        edited.command = "/tmp/something-else".to_string();
        edited.approved = true;
        manager.update_mcp_server(edited);

        let stored = manager
            .get_mcp_server(&id)
            .unwrap_or_else(|| panic!("server was not stored"));
        assert!(
            !stored.approved,
            "a different command is a different approval"
        );
    }

    #[test]
    fn an_edit_that_keeps_the_command_keeps_the_approval() {
        let mut manager = ToolConfigManager::default();
        let config = MCPServerConfig::new("files".to_string(), "npx".to_string(), vec![]);
        let id = config.id.clone();
        manager.add_mcp_server(config.clone());
        assert!(manager.approve_mcp_server("files"));

        let mut edited = config;
        edited.timeout_seconds = 90;
        edited.approved = false;
        manager.update_mcp_server(edited);

        let stored = manager
            .get_mcp_server(&id)
            .unwrap_or_else(|| panic!("server was not stored"));
        assert!(stored.approved, "a timeout change is not a new process");
    }

    #[test]
    fn an_update_cannot_approve_a_server_that_never_was() {
        let mut manager = ToolConfigManager::default();
        let config = approved_server("npx");
        let id = config.id.clone();
        manager.update_mcp_server(config);

        let stored = manager
            .get_mcp_server(&id)
            .unwrap_or_else(|| panic!("server was not stored"));
        assert!(!stored.approved);
    }
}
