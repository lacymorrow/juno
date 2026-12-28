//! Shared provider types — the single source of truth for provider identity,
//! model IDs, and model metadata. No dependencies on config or factory.

use crate::agent::tools::tool_versioning::ApiVersion;

// Model ID Constants - Single source of truth
pub mod model_ids {
    // Anthropic Claude Models — the current lineup, per the "Latest models"
    // table at <https://platform.claude.com/docs/en/about-claude/models/overview>.
    //
    // That page has renamed both of its sections: "Compare models" is now
    // "Latest models", and "Legacy models (still available)" is now "All
    // models", which lists the current four alongside every older model rather
    // than only the older ones. Read the "Latest models" table for the current
    // lineup and treat everything else in "All models" as legacy.
    // (Verified live 2026-12-22, LAC-10591.)
    pub const CLAUDE_FABLE_5_2: &str = "claude-fable-5-2";
    pub const CLAUDE_OPUS_5_6: &str = "claude-opus-5-6";
    pub const CLAUDE_SONNET_5_6: &str = "claude-sonnet-5-6";
    pub const CLAUDE_HAIKU_5_5: &str = "claude-haiku-5-5";

    // Anthropic Claude Models — the older rows of "All models" on that same
    // page: Fable 5.1, Fable 5, Opus 5.5, Opus 5, Opus 4.8, Opus 4.7, Opus 4.6,
    // Opus 4.5, Sonnet 5.5, Sonnet 5, Sonnet 4.6, Haiku 4.5. Still callable, so
    // they stay selectable, but only under advanced settings.
    //
    // (Sonnet 5 moved here from the current lineup when Sonnet 5.5 launched;
    // 2026-10-05 weekly check, LAC-4142. Fable 5.1 and Haiku 4.5 moved here
    // when Fable 5.2 and Haiku 5.5 launched; 2026-11-16 weekly check,
    // LAC-8375. Opus 5.5 and Sonnet 5.5 moved here when Opus 5.6 and Sonnet 5.6
    // launched; 2026-12-22 weekly check, LAC-10591.)
    //
    // NOTE: Only models the Anthropic API still serves belong here. Opus 4.1
    // (retired 2026-08-05), Opus 4, Sonnet 4 (both retired 2026-06-15), and
    // Sonnet 4.5 (page read `Retired` 2026-12-01, LAC-8397) were removed —
    // requests to retired models return 404. Verify against the live
    // deprecations page before adding an ID back:
    // https://platform.claude.com/docs/en/about-claude/model-deprecations
    //
    // ONE row in this catalog is deprecated rather than Active. It stays
    // until the deprecations page reads `Retired`, because a saved choice
    // still answers requests until then, so removing it early breaks
    // working function rather than tidying up after it.
    //
    // Removing a row no longer strands anyone who had it saved: a saved id
    // the catalog does not know is ported to the latest `Current` model of
    // its line, with a one-time notice in the chat (`Provider::port_retired_model`,
    // `retired_model.rs`, LAC-6399). That needs no per-model entry. It does
    // need each line to keep exactly one `Current` row, so when a new version
    // ships, the old row goes `Legacy` in the same change (a test enforces it).
    //
    // `CLAUDE_OPUS_4_5` (`claude-opus-4-5-20251101`): `Deprecated`
    // 2026-11-23, retirement 2027-01-22, replacement `claude-opus-5-6` or
    // `claude-opus-5-5` (verified live 2026-12-01, LAC-9474; still
    // `Deprecated` with the same dates when re-read 2026-12-28, LAC-10799,
    // where the page had added Opus 5.6 to the replacement column).
    //
    // Every other row here reads `Active`, Haiku 4.5 included (re-read
    // 2026-12-28 against the full deprecations status table: 15 of this
    // catalog's 16 rows `Active`, Opus 4.5 the one exception).
    //
    // Do not act on an announced retirement date alone: verify the page says
    // `Retired`. Keep each date here rather than in notes elsewhere, because
    // Sonnet 4.5's was tracked outside this file for seven weeks while the
    // row carried no marker at all, which is why its removal became a ticket
    // with nothing in the code to trigger it (LAC-8948).
    pub const CLAUDE_FABLE_5_1: &str = "claude-fable-5-1";
    pub const CLAUDE_FABLE_5: &str = "claude-fable-5";
    pub const CLAUDE_OPUS_5_5: &str = "claude-opus-5-5";
    pub const CLAUDE_SONNET_5_5: &str = "claude-sonnet-5-5";
    pub const CLAUDE_OPUS_5: &str = "claude-opus-5";
    pub const CLAUDE_OPUS_4_8: &str = "claude-opus-4-8";
    pub const CLAUDE_OPUS_4_7: &str = "claude-opus-4-7";
    pub const CLAUDE_OPUS_4_6: &str = "claude-opus-4-6";
    pub const CLAUDE_OPUS_4_5: &str = "claude-opus-4-5-20251101";
    pub const CLAUDE_SONNET_5: &str = "claude-sonnet-5";
    pub const CLAUDE_SONNET_4_6: &str = "claude-sonnet-4-6";
    pub const CLAUDE_HAIKU_4_5: &str = "claude-haiku-4-5-20251001";

    // Claude Mythos 5 / 5.1 / 5.2 are deliberately absent: the models-overview
    // page marks each one "limited availability" (verification-program access
    // only), so listing them would offer every user a model almost none of them
    // can call.

    // NOTE: computer-use tiering is NOT a list of model IDs here. Each model
    // declares what it supports in its own `ModelDefinition` (`computer_use`,
    // `availability`, `image_tier`), and the beta flag, tool types, screenshot
    // resolution, picker gating, picker mark, and system prompt all derive from
    // those fields. Adding a model means filling them in, not editing lists
    // scattered across the codebase — that drift is what this replaced.

    // OpenAI Models
    // `gpt-5.6-sol` is the migration target OpenAI names for the retired
    // computer-use-preview model, and its model page lists `computer_use`
    // under supported tools.
    pub const OPENAI_SOL_5_6: &str = "gpt-5.6-sol";
    pub const OPENAI_CODEX_5_3: &str = "gpt-5.3-codex";
    // OpenAI's `computer-use-preview` model was shut down 2026-07-23 and is
    // gone from this catalog. Do NOT reintroduce it, and do not confuse it with
    // `constants::events::tools::COMPUTER_USE_PREVIEW`, which is an unrelated
    // internal Tauri event name for the desktop cursor overlay.

    // Google Gemini Models — the "Model versions" list at
    // https://ai.google.dev/gemini-api/docs/computer-use
    pub const GEMINI_3_8_FLASH: &str = "gemini-3.8-flash";
    pub const GEMINI_3_7_FLASH: &str = "gemini-3.7-flash";
    pub const GEMINI_3_5_FLASH: &str = "gemini-3.5-flash";
    pub const GEMINI_3_5_FLASH_LITE: &str = "gemini-3.5-flash-lite";
    pub const GEMINI_3_FLASH_PREVIEW: &str = "gemini-3-flash-preview";
}

/// USD per million tokens, by token category.
///
/// The four categories are billed at different rates and a turn uses all four,
/// so a single "input price" cannot cost an agentic turn. Cache reads dominate
/// computer use — the system prompt and screenshot history are replayed every
/// turn — so `cache_read` is the load-bearing number here, not `input`.
///
/// `long_context`, when present, replaces all four rates once a request's
/// prompt tokens pass its threshold. When it is absent every prompt is billed
/// at the four rates above, however long it gets, so a provider tier that is
/// not declared here is a silent underprice and not an error.
///
/// There is deliberately no "threshold known, rates unknown" state: no
/// catalog model needs one, and a variant with no caller is machinery that
/// the first real case would be designed around rather than into (LAC-8405).
/// What guards the gap instead is the parity test in `cost_log`, which
/// refuses any tier that `scripts/pricing/prices.json` documents and this
/// table does not — a bare threshold included.
#[derive(Debug, Clone)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    /// Cache hits and refreshes.
    pub cache_read: f64,
    /// 5-minute cache writes. Juno never requests the 1-hour TTL.
    pub cache_write: f64,
    pub long_context: Option<LongContext>,
}

/// The rates that replace [`Rates`] above `threshold_tokens` prompt tokens.
#[derive(Debug, Clone)]
pub struct LongContext {
    pub threshold_tokens: u64,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

/// What one model's tokens cost Juno.
///
/// Three cases, kept apart on purpose. Collapsing `Subscription` and
/// `Unpublished` into "$0.00" is how a price gets undersized: the first is
/// genuinely free at the margin, the second is a number nobody has looked up.
#[derive(Debug, Clone)]
pub enum Price {
    /// Per-token API billing.
    Metered(Rates),
    /// Flat-rate seat the person already pays for (Claude Max/Pro, a ChatGPT
    /// plan). Marginal cost to Juno is zero, which is what makes a
    /// bring-your-own-plan tier viable — not the same thing as free.
    Subscription,
    /// The provider publishes no rate for this model. Costs nothing *known*,
    /// which is not the same as costing nothing.
    Unpublished,
}

impl Price {
    /// A metered model with no long-context tier. Every argument is USD per
    /// million tokens, in the order the pricing table lists them.
    pub const fn per_mtok(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Self {
        Price::Metered(Rates {
            input,
            output,
            cache_read,
            cache_write,
            long_context: None,
        })
    }

    /// [`per_mtok`](Self::per_mtok) plus the tier that takes over above
    /// `threshold_tokens` prompt tokens.
    #[allow(clippy::too_many_arguments)]
    pub const fn per_mtok_tiered(
        input: f64,
        output: f64,
        cache_read: f64,
        cache_write: f64,
        threshold_tokens: u64,
        long_input: f64,
        long_output: f64,
        long_cache_read: f64,
        long_cache_write: f64,
    ) -> Self {
        Price::Metered(Rates {
            input,
            output,
            cache_read,
            cache_write,
            long_context: Some(LongContext {
                threshold_tokens,
                input: long_input,
                output: long_output,
                cache_read: long_cache_read,
                cache_write: long_cache_write,
            }),
        })
    }
}

/// Model categories based on capabilities
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum ModelCategory {
    ComputerUse, // Models that support computer automation
    GeneralChat, // Models for general conversation and text generation
}

/// What a model can do with the computer, declared once per model.
///
/// The computer-use beta flag, the tool type strings sent to the API, whether
/// computer-use tools are registered at all, the "Chat only" mark in the model
/// picker, and the chat-only system-prompt addendum all derive from this.
/// (Screenshot resolution does not — that is `ImageTier`, a separate axis.)
///
/// Every value is verified against the provider's official documentation —
/// see the catalog in `Provider::model_definitions` for the per-model citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputerUse {
    /// Chat only. The model cannot see the screen or drive input, so its
    /// requests carry no computer-use tools and no computer-use beta flag.
    No,
    /// Supported through Anthropic's built-in computer-use tools at this
    /// tool version, which also selects the matching beta flag.
    AnthropicTool(ApiVersion),
    /// Supported through Juno's own function tools (OpenAI, Gemini, Rig) or
    /// Juno's own in-process MCP server (Claude CLI). Capable, but no Anthropic tool
    /// version applies, so no Anthropic beta flag is sent.
    FunctionTools,
}

impl ComputerUse {
    /// Whether *Juno* can drive the computer with this model today.
    ///
    /// There is no longer a "capable but unusable" case: Juno sends both the
    /// legacy `computer_*` tools and the `computer_toolset_20260801` toolset,
    /// so every model that can drive the computer has a tool version Juno can
    /// actually send it.
    pub fn is_supported(&self) -> bool {
        !matches!(self, ComputerUse::No)
    }

    /// Whether this model drives the computer through the
    /// `computer_toolset_20260801` toolset rather than a single `computer`
    /// tool.
    ///
    /// This is the one switch between the two wire formats. Everything the
    /// toolset changes — no `name` on the request entry, no beta header, member
    /// tool names instead of `input.action`, `toolset_name` echoed on results —
    /// hangs off this answer, and it is read from the tool version the model
    /// declares, never from `availability` or `toolset_ga`.
    pub fn uses_toolset(&self) -> bool {
        self.anthropic_version()
            .is_some_and(|version| version.is_toolset())
    }

    /// The Anthropic computer-use tool version this model takes, if any.
    pub fn anthropic_version(&self) -> Option<&ApiVersion> {
        match self {
            ComputerUse::AnthropicTool(version) => Some(version),
            _ => None,
        }
    }
}

/// Whether Juno offers a model by default, or keeps it for people who
/// deliberately go looking.
///
/// This tracks the provider's own lifecycle label, not any tool version.
/// For Anthropic that is the split on
/// <https://platform.claude.com/docs/en/about-claude/models/overview>: the
/// "Latest models" table is `Current` (Fable 5.2, Opus 5.6, Sonnet 5.6,
/// Haiku 5.5) and every older row of "All models" is `Legacy` (Fable 5.1,
/// Fable 5, Opus 5.5, Opus 5, Opus 4.8, Opus 4.7, Opus 4.6, Opus 4.5,
/// Sonnet 5.5, Sonnet 5, Sonnet 4.6, Haiku 4.5). Note "All models" lists the
/// current four as well, so it is not itself the legacy list. Both lists
/// re-read live 2026-12-28 (LAC-10799); Opus 5.5 and Sonnet 5.5 crossed from
/// the first to the second on 2026-12-22 (LAC-10591), so read the page rather
/// than this sentence.
///
/// `Legacy` models stay callable. The chat picker (`ChatInput`) hides them,
/// except the selected one (LAC-9116). The Settings picker, mounted only while
/// advanced settings are on, lists every model the backend reports (LAC-8407).
///
/// Toolset GA is a *separate* axis: see `ModelDefinition::toolset_ga`. #580
/// conflated the two, which is how a model Anthropic had already moved to
/// "Legacy" ended up as Juno's recommended default.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum Availability {
    Current,
    Legacy,
}

/// The image size a model accepts, which sets the screenshot resolution Juno
/// captures at.
///
/// Source: the resolution tier table at
/// <https://platform.claude.com/docs/en/build-with-claude/vision#evaluate-image-size>
/// — "High-resolution | Claude 4.7 and later models | 2576 px | 4784" and
/// "Standard | All other models | 1568 px | 1568". Note this does NOT line up
/// with the computer-use tool version: Opus 4.6 and Opus 4.5 take the same
/// `computer_20251124` tool as Opus 4.7 but sit on the standard image tier.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum ImageTier {
    /// 2576 px long edge, 4784 visual tokens. Claude 4.7 and later.
    HighResolution,
    /// 1568 px long edge. Every other model.
    Standard,
}

/// Model definition with all metadata.
///
/// These three capability fields are the one association table. Nothing else in
/// the codebase may keep its own list of model IDs to answer these questions.
#[derive(Debug, Clone)]
pub struct ModelDefinition {
    pub id: &'static str,
    pub name: &'static str,
    /// The computer-use tool version this model actually supports, or
    /// `ComputerUse::No` for a chat-only model.
    pub computer_use: ComputerUse,
    /// Whether the model is offered by default or only under advanced settings.
    pub availability: Availability,
    /// Whether Anthropic documents this model as GA on the
    /// `computer_toolset_20260801` client toolset, at
    /// <https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool>.
    ///
    /// Read it off that page's **Availability** section, under "Cloud
    /// platform: Claude API", which lists every model with computer-use
    /// support. A row annotated "Beta requires computer-use-2025-11-24" or
    /// "Beta requires computer-use-2025-01-24" is **not** toolset-GA; a row
    /// with no beta annotation is. The **Earlier tool versions** table names
    /// the models for each earlier version and corroborates it. Both read
    /// live 2026-12-28 (LAC-10799). Groups as of that date, Claude API:
    ///
    /// - toolset only (in neither earlier-version row): Fable 5.2, Opus 5.6,
    ///   Opus 5.5, Sonnet 5.6, Sonnet 5.5, Haiku 5.5
    /// - toolset and `computer_20251124`: Fable 5.1, Fable 5, Opus 5,
    ///   Opus 4.8, Sonnet 5
    /// - `computer_20251124` only: Opus 4.7, Opus 4.6, Opus 4.5, Sonnet 4.6
    /// - `computer_20250124` only: Haiku 4.5
    ///
    /// **Those four groups are a dated snapshot, not a spec.** The live
    /// Availability section is the authority; re-derive from it rather than
    /// extending this list, which is only as good as its date. Reading a
    /// dated claim in this file as a current rule is what produced both of
    /// the defects LAC-10022 fixed.
    ///
    /// This doc comment used to say "lists this model under `supportedModels`".
    /// Do not go back to that. `supportedModels` was a frontmatter block
    /// holding the page's *general* computer-use list, Haiku 4.5 and the then
    /// current Sonnet 4.5 included, both of which drive the computer on
    /// `computer_20250124` and return a 400 for the toolset. Reading it as the
    /// toolset list marks such a row toolset-GA, and because the test below
    /// only asserts the two fields *agree*, it then pushes `computer_use` to
    /// the toolset to match: two consistent wrong fields, a passing guard, and
    /// a 400 on every request for that model. That is the #580 conflation of
    /// lifecycle and toolset support in a new place. The block has since been
    /// removed from the page altogether (0 occurrences, 2026-12-07), so the
    /// citation named a construct that no longer existed.
    ///
    /// This is the documented fact. What Juno *sends* is the tool version in
    /// `computer_use`, and for every Anthropic row the two must agree — a model
    /// listed as toolset-GA declares `ApiVersion::ComputerToolset20260801`, and
    /// one that is not declares an earlier version. `catalog_toolset_ga_agrees_with_the_declared_tool_version`
    /// asserts exactly that, so the documented fact and the wire format cannot
    /// drift apart. False for every non-Anthropic provider.
    ///
    /// Ask `uses_computer_toolset()` when you need to know which request shape
    /// to build; this field is the citation, that method is the behaviour.
    pub toolset_ga: bool,
    /// The image size tier, which decides screenshot capture resolution.
    pub image_tier: ImageTier,
    /// Accepts `thinking: {type: "adaptive"}`. Older models require
    /// `budget_tokens` and reject `adaptive` with a 400, so the provider omits
    /// the parameter when this is false.
    pub adaptive_thinking: bool,
    /// Accepts the server-side `fallbacks` parameter (beta
    /// `server-side-fallback-2026-07-01`), so a safety refusal is retried on a
    /// fallback model in the same round trip.
    pub server_side_fallback: bool,
    pub is_recommended: bool,
    /// The job this model does for the smart-routing beta, if any. At most one
    /// model per provider holds each role; `router::` reads the table to find
    /// them, so no call site keeps its own model list.
    pub router_role: Option<RouterRole>,
    /// What this model's tokens cost, USD per million. Read by `cost_log` to
    /// price a turn; nothing else may keep its own rates.
    ///
    /// Verify against the LIVE pricing page, never a cached model catalog. A
    /// catalog bundled with a tool had Sonnet 5.5 cache reads at $0.20/MTok
    /// when the published rate is $0.10 — a 2x error on the rate that dominates
    /// computer-use turns (LAC-3106, LAC-4127).
    pub price: Price,
}

/// A job a model does for the smart-routing beta (`agent::router`).
///
/// Routing is a policy, not a capability, but it belongs in this table for the
/// same reason `is_recommended` does: the moment it lives anywhere else it
/// becomes a second list of model IDs that can drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterRole {
    /// Reads each request and decides its route. Must be cheap and fast; it
    /// never drives the computer.
    Classifier,
    /// Answers requests the classifier marks as conversation. Must be a
    /// current model that can still drive the computer, so a request routed
    /// here by mistake keeps every tool it would otherwise have had.
    Chat,
}

impl ModelDefinition {
    /// Whether this model can drive the computer. Derived, never stored —
    /// a stored copy is how the catalog drifted into claiming every model
    /// supports computer use.
    pub fn supports_computer_use(&self) -> bool {
        self.computer_use.is_supported()
    }

    /// Whether this model drives the computer through the
    /// `computer_toolset_20260801` toolset. Derived from the declared tool
    /// version, never from `availability` and never from `toolset_ga`.
    ///
    /// This picks a request shape. It is not a visibility rule and not an
    /// advanced opt-in: Juno's default model (Opus 5.6) is one of these, so a
    /// picker that filtered on it would hide the default and the only
    /// `is_recommended` Anthropic row (LAC-6396, LAC-8407). That is why it is
    /// no longer serialized to the frontend at all (LAC-7431) — the only
    /// consumer that ever read it read it wrongly.
    pub fn uses_computer_toolset(&self) -> bool {
        self.computer_use.uses_toolset()
    }

    /// The category this model falls into, derived from its capability.
    pub fn category(&self) -> ModelCategory {
        if self.supports_computer_use() {
            ModelCategory::ComputerUse
        } else {
            ModelCategory::GeneralChat
        }
    }
}

/// Model information for serialization (UI display)
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub category: ModelCategory,
    pub supports_computer_use: bool,
    pub is_recommended: bool,
    /// True when the provider lists the model as legacy. The chat picker hides
    /// these unless selected; the Settings picker lists them. See `Availability`.
    pub is_legacy: bool,
}

impl From<&ModelDefinition> for ModelInfo {
    fn from(def: &ModelDefinition) -> Self {
        ModelInfo {
            id: def.id.to_string(),
            name: def.name.to_string(),
            category: def.category(),
            supports_computer_use: def.supports_computer_use(),
            is_recommended: def.is_recommended,
            is_legacy: def.availability == Availability::Legacy,
        }
    }
}

/// Enumeration of available AI providers
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Provider {
    Anthropic,
    OpenAI,
    Rig,
    Gemini,
    /// Claude CLI (Claude Code) — subprocess-based provider, no API key needed.
    /// Uses the locally installed `claude` binary with the user's existing auth.
    ClaudeCli,
    /// Codex CLI: subprocess-based provider, no API key needed.
    /// Uses the locally installed `codex` binary with the user's ChatGPT-plan auth.
    CodexCli,
    /// GitHub Copilot: Claude through the Copilot API's Anthropic Messages
    /// endpoint, authenticated with the person's GitHub sign-in. No API key.
    /// See [`super::copilot`].
    Copilot,
}

impl Provider {
    /// Convert a string to a Provider enum
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "anthropic" => Some(Provider::Anthropic),
            "openai" => Some(Provider::OpenAI),
            "rig" => Some(Provider::Rig),
            "gemini" => Some(Provider::Gemini),
            "claude_cli" | "claude-cli" | "claudecli" => Some(Provider::ClaudeCli),
            "codex_cli" | "codex-cli" | "codexcli" => Some(Provider::CodexCli),
            "copilot" | "github_copilot" | "github-copilot" => Some(Provider::Copilot),
            _ => None,
        }
    }

    /// The provider's canonical identifier — the exact inverse of
    /// [`from_str`](Self::from_str), which also accepts other spellings.
    ///
    /// This is the machine-readable name (`claude_cli`), not the human one;
    /// use [`display_name`](Self::display_name) for anything a person reads.
    pub fn as_str(&self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAI => "openai",
            Provider::Rig => "rig",
            Provider::Gemini => "gemini",
            Provider::ClaudeCli => "claude_cli",
            Provider::CodexCli => "codex_cli",
            Provider::Copilot => "copilot",
        }
    }

    /// Get display name for the provider
    pub fn display_name(&self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic Claude",
            Provider::OpenAI => "OpenAI GPT",
            Provider::Rig => "Rig AI Agent",
            Provider::Gemini => "Google Gemini",
            Provider::ClaudeCli => "Claude CLI",
            Provider::CodexCli => "Codex CLI",
            Provider::Copilot => "GitHub Copilot",
        }
    }

    /// Get description for the provider
    pub fn description(&self) -> &'static str {
        match self {
            Provider::Anthropic => {
                "High-performance AI assistant with advanced reasoning capabilities"
            }
            Provider::OpenAI => "OpenAI's GPT models for conversational AI and text generation",
            Provider::Rig => "Rig framework for building AI agents with structured outputs",
            Provider::Gemini => "Google's Gemini models for multimodal AI capabilities",
            Provider::ClaudeCli => "Use your local Claude CLI installation — no API key required",
            Provider::CodexCli => {
                "Use your local Codex CLI installation with your ChatGPT plan, no API key required"
            }
            Provider::Copilot => {
                "Use Claude through your GitHub Copilot plan and GitHub sign-in, no API key required"
            }
        }
    }

    /// What `model` can do with the computer, as declared in the catalog.
    ///
    /// An unknown model is treated as chat-only: Juno would rather refuse with
    /// a clear message than send computer-use tools a model will reject.
    pub fn computer_use(&self, model: &str) -> ComputerUse {
        self.model_definitions()
            .iter()
            .find(|def| def.id == model)
            .map(|def| def.computer_use.clone())
            .unwrap_or(ComputerUse::No)
    }

    /// The computer-use beta flag for `model`, or `None` when the model sends
    /// no computer-use tools (chat-only) or needs no Anthropic beta flag.
    pub fn computer_use_beta_flag(&self, model: &str) -> Option<&'static str> {
        self.computer_use(model)
            .anthropic_version()
            .and_then(|version| version.beta_flag())
    }

    /// Whether `model` drives the computer through the
    /// `computer_toolset_20260801` toolset rather than a single `computer` tool.
    ///
    /// The one question the provider asks to pick a wire format. An unknown
    /// model answers `false` and keeps the legacy path, which is the safe
    /// direction: the worst case is an older tool version, not a rejected
    /// request.
    pub fn uses_computer_toolset(&self, model: &str) -> bool {
        self.computer_use(model).uses_toolset()
    }

    /// The `toolset_name` that `model`'s computer tool calls carry, if it uses
    /// a toolset. `None` on the legacy path, where tool calls have no toolset.
    pub fn computer_toolset_name(&self, model: &str) -> Option<&'static str> {
        self.computer_use(model)
            .anthropic_version()
            .and_then(|version| version.toolset_name())
    }

    /// Resolve the correct tool API type for the given model.
    ///
    /// The model's declared computer-use version decides this: a model that
    /// takes `computer_20251124` gets that computer type, a model that takes
    /// `computer_20250124` gets that one, and anything Juno does not have a
    /// declaration for keeps the type the tool registered with.
    pub fn resolve_tool_type(&self, tool_name: &str, registered_type: &str, model: &str) -> String {
        match self {
            Provider::Anthropic | Provider::Copilot => {
                match self.computer_use(model).anthropic_version() {
                    Some(version) => match tool_name {
                        "computer" => version.computer_tool_type().to_string(),
                        "str_replace_based_edit_tool" => version.editor_tool_type().to_string(),
                        // bash is the same type across every version Juno supports.
                        _ => registered_type.to_string(),
                    },
                    None => registered_type.to_string(),
                }
            }
            _ => registered_type.to_string(),
        }
    }

    /// Get model definitions for the provider.
    ///
    /// This is the one association table. Every per-model question the codebase
    /// asks — computer-use tool version, computer-use beta flag, editor tool
    /// type, screenshot resolution tier, adaptive thinking, server-side
    /// fallbacks, whether the picker shows it by default — is answered from a
    /// field here. There are no `&[&str]` model lists anywhere else, because
    /// four of them drifted out of agreement and that is what this replaced.
    ///
    /// Every value is verified against official documentation:
    ///
    /// - computer-use tool version and toolset GA list:
    ///   <https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool>
    /// - image tier:
    ///   <https://platform.claude.com/docs/en/build-with-claude/vision#evaluate-image-size>
    /// - Gemini computer-use models:
    ///   <https://ai.google.dev/gemini-api/docs/computer-use>
    /// - OpenAI per-model supported tools:
    ///   <https://developers.openai.com/api/docs/models>
    ///
    /// Do not edit these from memory. Re-read those pages.
    pub fn model_definitions(&self) -> &'static [ModelDefinition] {
        // The Anthropic computer-use tool versions Juno sends today.
        //
        // `CU_20251124` is the DEFAULT. `CU_TOOLSET` is the current GA toolset,
        // and a model gets it only when it accepts nothing earlier — today that
        // is the whole current lineup (Fable 5.2, Opus 5.5, Sonnet 5.5,
        // Haiku 5.5), each of which 400s on `computer_20251124` on the Claude
        // API. The toolset is not an upgrade to reach for: it
        // costs roughly 2x the input-token overhead on every request (4,530 vs
        // 2,152 on an identical call, measured against the live API
        // 2026-09-22) because it ships 17 member tool definitions instead of
        // one. `toolset_ga` records which models *could* take it;
        // `catalog_toolset_ga_agrees_with_the_declared_tool_version` asserts
        // Juno never sends it to a model that is not on that list.
        const CU_TOOLSET: ComputerUse =
            ComputerUse::AnthropicTool(ApiVersion::ComputerToolset20260801);
        const CU_20251124: ComputerUse = ComputerUse::AnthropicTool(ApiVersion::Computer20251124);
        const CU_20250124: ComputerUse = ComputerUse::AnthropicTool(ApiVersion::Computer20250124);

        match self {
            Provider::Anthropic => {
                // A named `const` rather than a bare `&[..]`: implicit static
                // promotion does not cover `const fn` calls, and every row now
                // calls `Price::per_mtok`. Naming the constant makes the
                // `'static` explicit instead of hoping promotion applies.
                const MODELS: &[ModelDefinition] = &[
                    // --- Current lineup (models overview "Latest models") ---
                    // Fable 5.2 replaced Fable 5.1 in the current lineup
                    // (2026-11-16 weekly check, LAC-8375). Same request surface
                    // as Fable 5.1 — always-on adaptive thinking, forced
                    // `tool_choice` rejected, the same refusal handling — at a
                    // lower price, with one difference that matters here: the
                    // earlier `computer_20251124` tool returns a 400 on every
                    // platform except Amazon Bedrock, so this row is
                    // toolset-only.
                    //
                    // It also REQUIRES 30-day data retention: a request from an
                    // organization or workspace without it returns a 400
                    // `invalid_request_error`, whatever else is in the request.
                    // Nothing Juno can detect in advance, but it is the first
                    // thing to check when someone reports that only this model
                    // fails for them.
                    ModelDefinition {
                        id: model_ids::CLAUDE_FABLE_5_2,
                        name: "Claude Fable 5.2",
                        price: Price::per_mtok(8.0, 40.0, 0.20, 10.0),
                        computer_use: CU_TOOLSET,
                        availability: Availability::Current,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: true,
                        // Opus 5.6 is the recommended default for computer use.
                        is_recommended: false,
                        router_role: None,
                    },
                    // Opus 5.6 replaced Opus 5.5 in the current lineup
                    // (2026-12-22 weekly check, LAC-10591) and inherits the
                    // default. Every capability axis was re-read rather than
                    // carried over from the row below — a new model in an
                    // existing line changed four of six when Haiku 5.5 landed
                    // (LAC-4856) — and all six happen to match Opus 5.5 this
                    // time, prices included ($4/$20 with 0.05x cache hits).
                    //
                    // One thing is new and it lands on the DEFAULT model: Opus
                    // 5.6 is a **Covered Model**, so it requires 30-day data
                    // retention. An organization on standard Claude API
                    // retention already meets that and notices nothing; only a
                    // Legacy ZDR organization has to check eligibility
                    // (api-and-data-retention#model-specific-data-retention-requirements).
                    // Milder than Fable 5.2, which the same list makes
                    // unavailable under Legacy ZDR unless Anthropic authorizes
                    // it outright — but it is the first time Juno's default
                    // carries the requirement at all, so it is the first thing
                    // to check when a request fails only on this model.
                    ModelDefinition {
                        id: model_ids::CLAUDE_OPUS_5_6,
                        name: "Claude Opus 5.6",
                        price: Price::per_mtok(4.0, 20.0, 0.20, 5.0),
                        // Toolset-only on the Claude API: the docs name this
                        // model as the example of one that "accepts the
                        // computer_toolset_20260801 toolset but not your
                        // version", and the `computer_20251124` row of Earlier
                        // tool versions does not list it.
                        computer_use: CU_TOOLSET,
                        availability: Availability::Current,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: true,
                        is_recommended: true,
                        router_role: None,
                    },
                    // Sonnet 5.6 replaced Sonnet 5.5 in the current lineup
                    // (2026-12-22 weekly check, LAC-10591). Same six axes as
                    // Sonnet 5.5 and the same prices ($2/$10, 0.05x cache
                    // hits), each re-read rather than inherited. Unlike Opus
                    // 5.6 it is NOT a Covered Model, so no data-retention
                    // requirement applies to it.
                    ModelDefinition {
                        id: model_ids::CLAUDE_SONNET_5_6,
                        name: "Claude Sonnet 5.6",
                        price: Price::per_mtok(2.0, 10.0, 0.10, 2.50),
                        // Toolset-only on the Claude API, exactly like Opus 5.6.
                        // Sending the legacy tool here would 400.
                        //
                        // This used to quote the docs as "Claude 5.5 and later
                        // models support computer use only through the
                        // computer_toolset_20260801 toolset". That sentence is
                        // no longer on the page (0 occurrences, re-checked
                        // 2026-12-22), and the generation rule it states is not
                        // the rule: Fable 5.2 sorts below 5.5 and is
                        // toolset-only anyway, while Fable 5.1, Fable 5, Opus 5,
                        // Opus 4.8 and Sonnet 5 all sort below 5.5 and take the
                        // toolset too. Toolset support is per model, read off
                        // the Availability section (see `toolset_ga`), never
                        // inferred from a version number.
                        computer_use: CU_TOOLSET,
                        availability: Availability::Current,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        // Listed among the models that accept the `fallbacks`
                        // parameter on the server-side-fallback page, unlike
                        // Sonnet 5 and Haiku 5.5. Carve-out worth knowing: on
                        // Opus 5.6 and Sonnet 5.6 a `general_harms` or
                        // `reasoning_extraction` refusal is never retried even
                        // when fallback models are named, so the parameter is
                        // accepted and simply does less than on the 5.5 rows.
                        server_side_fallback: true,
                        is_recommended: false,
                        // The router's Chat model must be current and able to
                        // drive the computer; Sonnet 5.6 is the current Sonnet,
                        // so the role moves here from the now-legacy Sonnet 5.5.
                        // It pays the toolset's ~2x input overhead on tool turns
                        // — accepted, because the role requires a current model
                        // and Sonnet 5.6 is the only current non-Opus/non-Haiku
                        // one.
                        router_role: Some(RouterRole::Chat),
                    },
                    // Haiku 5.5 replaced Haiku 4.5 in the current lineup
                    // (2026-11-16 weekly check, LAC-8375). Every axis moved, so
                    // this is not a version bump of the row above it: the
                    // toolset instead of `computer_20250124`, adaptive thinking
                    // instead of `budget_tokens` (which now 400s), and the
                    // high-resolution image tier instead of standard — which
                    // means Juno captures screenshots for it at 2576 px, not
                    // 1568 px.
                    //
                    // Priced by prompt length rather than by a long-context
                    // tier bolted onto one rate: a request whose prompt passes
                    // 100k tokens pays 5x on all four categories, counting
                    // cache reads and writes toward that length, and each
                    // request is priced on its own.
                    //
                    // The one capability it does NOT have is a server-side
                    // fallback. It is named on the refusals page because it has
                    // safety classifiers, but that page also says it has no
                    // server-side fallback: `fallbacks: "default"` leaves a
                    // decline standing and a list of fallback models returns a
                    // 400. So `server_side_fallback` is false and Juno omits
                    // the parameter.
                    ModelDefinition {
                        id: model_ids::CLAUDE_HAIKU_5_5,
                        name: "Claude Haiku 5.5",
                        price: Price::per_mtok_tiered(
                            0.10, 0.50, 0.01, 0.125, 100_000, 0.50, 2.50, 0.05, 0.625,
                        ),
                        computer_use: CU_TOOLSET,
                        availability: Availability::Current,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        // The Classifier role follows the current Haiku: 10x
                        // cheaper per input token than Haiku 4.5 and the fastest
                        // model in the lineup. The toolset overhead does not
                        // reach it — `router::build_classifier_request` sends
                        // one tool of its own and no computer-use tools — and
                        // Haiku 5.5 still accepts the forced `tool_choice` that
                        // request depends on, unlike the current Opus/Sonnet rows.
                        router_role: Some(RouterRole::Classifier),
                    },
                    // --- Legacy: the older rows of "All models" ---
                    // Every one of these still answers requests; the picker
                    // just keeps them behind advanced settings.
                    //
                    // Fable 5.1 keeps `computer_20251124`: the toolset-only
                    // rule applies to Fable 5.2, not to it, and it is still
                    // listed under that tool version's models.
                    ModelDefinition {
                        id: model_ids::CLAUDE_FABLE_5_1,
                        name: "Claude Fable 5.1",
                        price: Price::per_mtok(10.0, 50.0, 0.25, 12.50),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: true,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::CLAUDE_FABLE_5,
                        name: "Claude Fable 5",
                        price: Price::per_mtok(10.0, 50.0, 1.0, 12.50),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: true,
                        is_recommended: false,
                        router_role: None,
                    },
                    // Opus 5.5 and Sonnet 5.5 moved here when 5.6 launched
                    // (2026-12-22, LAC-10591). They are still `Active` on the
                    // deprecations page with no retirement notice (floors
                    // 2027-09-22 and 2027-09-28), so they stay selectable — and
                    // they are still TOOLSET-ONLY: going legacy changed their
                    // lifecycle, not their request shape. Reading `Legacy` as
                    // "takes the earlier tool" would send `computer_20251124`
                    // to a model that 400s on it.
                    ModelDefinition {
                        id: model_ids::CLAUDE_OPUS_5_5,
                        name: "Claude Opus 5.5",
                        price: Price::per_mtok(4.0, 20.0, 0.20, 5.0),
                        computer_use: CU_TOOLSET,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: true,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::CLAUDE_OPUS_5,
                        name: "Claude Opus 5",
                        price: Price::per_mtok(5.0, 25.0, 0.50, 6.25),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: true,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::CLAUDE_OPUS_4_8,
                        name: "Claude Opus 4.8",
                        price: Price::per_mtok(5.0, 25.0, 0.50, 6.25),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    // Opus 4.7 is the last model on the high-resolution image
                    // tier ("Claude 4.7 and later models").
                    ModelDefinition {
                        id: model_ids::CLAUDE_OPUS_4_7,
                        name: "Claude Opus 4.7",
                        price: Price::per_mtok(5.0, 25.0, 0.50, 6.25),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: false,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::CLAUDE_OPUS_4_6,
                        name: "Claude Opus 4.6",
                        price: Price::per_mtok(5.0, 25.0, 0.50, 6.25),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    // Sonnet 5 moved to legacy when Sonnet 5.5 launched
                    // (2026-10-05 weekly check). Its tool version is unchanged:
                    // it still accepts the cheaper computer_20251124, so that is
                    // what Juno sends — the 5.5 "toolset-only" rule does not
                    // apply to it. It is toolset-GA but not fallback-capable.
                    ModelDefinition {
                        id: model_ids::CLAUDE_SONNET_5_5,
                        name: "Claude Sonnet 5.5",
                        price: Price::per_mtok(2.0, 10.0, 0.10, 2.50),
                        computer_use: CU_TOOLSET,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: true,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::CLAUDE_SONNET_5,
                        name: "Claude Sonnet 5",
                        price: Price::per_mtok(2.0, 10.0, 0.20, 2.50),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::CLAUDE_SONNET_4_6,
                        name: "Claude Sonnet 4.6",
                        price: Price::per_mtok(3.0, 15.0, 0.30, 3.75),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::CLAUDE_OPUS_4_5,
                        name: "Claude Opus 4.5",
                        price: Price::per_mtok(5.0, 25.0, 0.50, 6.25),
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    // Haiku 4.5 keeps every capability it had; only its
                    // lifecycle label moved when Haiku 5.5 launched. It is the
                    // one model in this catalog on the older computer_20250124
                    // tool version. It is not chat only; it is just further
                    // behind.
                    ModelDefinition {
                        id: model_ids::CLAUDE_HAIKU_4_5,
                        name: "Claude Haiku 4.5",
                        price: Price::per_mtok(1.0, 5.0, 0.10, 1.25),
                        computer_use: CU_20250124,
                        availability: Availability::Legacy,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                ];
                MODELS
            }
            // Juno drives OpenAI and Gemini with its own function tools and
            // screenshots rather than those providers' native computer tools,
            // so what a model needs here is image input plus function calling.
            // No Anthropic tool version or image tier applies.
            Provider::OpenAI => {
                const MODELS: &[ModelDefinition] = &[
                    ModelDefinition {
                        id: model_ids::OPENAI_SOL_5_6,
                        name: "GPT-5.6 Sol",
                        // Verified 2026-12-01 against developers.openai.com/api/docs/models/gpt-5.6-sol
                        // and /api/docs/pricing, standard tier, after the promo ended
                        // on 2026-11-30 (LAC-8441). Above 272K input tokens the whole
                        // request bills at 2x input and 1.5x output; cache writes are
                        // 1.25x the input rate for the default 30-minute lifetime.
                        price: Price::per_mtok_tiered(
                            5.0, 30.0, 0.50, 6.25,    // short context
                            272_000, // threshold, prompt tokens
                            10.0, 45.0, 1.00, 12.50, // long context
                        ),
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: true,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::OPENAI_CODEX_5_3,
                        name: "GPT-5.3 Codex",
                        // No separate cache-write charge, so a written token costs
                        // the input rate. 0.0 here would price it as free.
                        price: Price::per_mtok(1.75, 14.0, 0.175, 1.75),
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                ];
                MODELS
            }
            Provider::Rig => {
                const MODELS: &[ModelDefinition] = &[ModelDefinition {
                    id: model_ids::OPENAI_SOL_5_6,
                    name: "GPT-5.6 Sol via Rig",
                    // Verified 2026-12-01 against developers.openai.com/api/docs/models/gpt-5.6-sol
                    // and /api/docs/pricing, standard tier, after the promo ended
                    // on 2026-11-30 (LAC-8441). Above 272K input tokens the whole
                    // request bills at 2x input and 1.5x output; cache writes are
                    // 1.25x the input rate for the default 30-minute lifetime.
                    price: Price::per_mtok_tiered(
                        5.0, 30.0, 0.50, 6.25,    // short context
                        272_000, // threshold, prompt tokens
                        10.0, 45.0, 1.00, 12.50, // long context
                    ),
                    computer_use: ComputerUse::FunctionTools,
                    availability: Availability::Current,
                    toolset_ga: false,
                    image_tier: ImageTier::Standard,
                    adaptive_thinking: false,
                    server_side_fallback: false,
                    is_recommended: true,
                    router_role: None,
                }];
                MODELS
            }
            Provider::Gemini => {
                const MODELS: &[ModelDefinition] = &[
                    ModelDefinition {
                        id: model_ids::GEMINI_3_8_FLASH,
                        name: "Gemini 3.8 Flash",
                        price: Price::per_mtok(0.75, 3.75, 0.075, 0.0),
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: true,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::GEMINI_3_7_FLASH,
                        name: "Gemini 3.7 Flash",
                        price: Price::Unpublished,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::GEMINI_3_5_FLASH,
                        name: "Gemini 3.5 Flash",
                        price: Price::Unpublished,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::GEMINI_3_5_FLASH_LITE,
                        name: "Gemini 3.5 Flash-Lite",
                        price: Price::per_mtok(0.30, 2.50, 0.03, 0.0),
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: model_ids::GEMINI_3_FLASH_PREVIEW,
                        name: "Gemini 3 Flash Preview",
                        price: Price::per_mtok(0.50, 3.0, 0.05, 0.0),
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                ];
                MODELS
            }
            // The CLI drives the desktop through Juno's own in-process MCP
            // server rather than Anthropic's built-in computer tool, so it
            // picks its own tool versions and Juno sends no Anthropic beta
            // flag. The aliases track the current generation, which is the
            // high-resolution image tier.
            //
            // These IDs are FLOATING pointers, so a new model release changes
            // what a row describes with no ID anywhere to grep for. `haiku` sat
            // on the standard tier because the latest Haiku was 4.5; Haiku 5.5
            // is documented on the high-resolution tier, so the row moved with
            // it (2026-11-16 weekly check, LAC-8375). Re-read these three rows
            // on every model check, not just the dated ones.
            Provider::ClaudeCli => {
                const MODELS: &[ModelDefinition] = &[
                    ModelDefinition {
                        id: "sonnet",
                        name: "Claude Sonnet (via CLI)",
                        price: Price::Subscription,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: true,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "opus",
                        name: "Claude Opus (via CLI)",
                        price: Price::Subscription,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "haiku",
                        name: "Claude Haiku (via CLI)",
                        price: Price::Subscription,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                ];
                MODELS
            }
            // Codex CLI: the person's ChatGPT plan. Drives the desktop through
            // Juno's own in-process MCP server (`codex_session::mcp_config_args`),
            // like the Claude CLI, so no Anthropic tool version applies. IDs are
            // what `codex app-server` `model/list` returned for a ChatGPT login
            // on 2026-10-07 (codex-cli 0.159.0); `gpt-5-codex` and `gpt-5` are
            // refused with a 400 on ChatGPT accounts. The plan's catalog moves,
            // so re-check with `model/list` rather than from memory.
            Provider::CodexCli => {
                const MODELS: &[ModelDefinition] = &[
                    ModelDefinition {
                        id: "gpt-6-luna",
                        name: "GPT-6 Luna (via Codex)",
                        price: Price::Subscription,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: true,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "gpt-5.6-terra",
                        name: "GPT-5.6 Terra (via Codex)",
                        price: Price::Subscription,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "gpt-5.6-luna",
                        name: "GPT-5.6 Luna (via Codex)",
                        price: Price::Subscription,
                        computer_use: ComputerUse::FunctionTools,
                        availability: Availability::Current,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                ];
                MODELS
            }
            // GitHub Copilot: the same Claude models, served by the Copilot
            // API's Anthropic Messages endpoint under Copilot's own IDs
            // (dotted, `claude-opus-5.6`). Every row was checked against the
            // live API on 2026-11-12 (`GET {endpoints.api}/models`, then a
            // computer-use request per model to `/v1/messages`); the model list
            // was re-read on 2026-12-22:
            //
            // - the computer-use tool versions match the Claude API's, except
            //   that Haiku 5.5 (Copilot-only here) takes the toolset;
            // - `fallbacks` is rejected ("Extra inputs are not permitted"), so
            //   no row is fallback-capable;
            // - premium requests are covered by the plan, so the price is the
            //   subscription.
            //
            // Only Claude: Copilot serves GPT models through `/responses` and
            // Gemini through `/chat/completions`, neither of which this
            // provider speaks.
            Provider::Copilot => {
                const MODELS: &[ModelDefinition] = &[
                    // Opus 5.6 and Sonnet 5.6 reached Copilot too, confirmed
                    // live on 2026-12-22 (`GET {endpoints.api}/models`:
                    // `claude-opus-5.6` and `claude-sonnet-5.6`, both
                    // `preview: false`, both serving `/v1/messages`). Their
                    // capability rows are derived from the Claude API rows for
                    // the same models rather than wire-probed per model the way
                    // the 2026-11-12 pass did, because the fleet's Copilot plan
                    // is `free_limited_copilot`, which serves no Claude over
                    // HTTP. `copilot_rows_agree_with_the_same_models_on_the_claude_api`
                    // is what holds the derivation honest.
                    ModelDefinition {
                        id: "claude-opus-5.6",
                        name: "Claude Opus 5.6 (via Copilot)",
                        price: Price::Subscription,
                        computer_use: CU_TOOLSET,
                        availability: Availability::Current,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: true,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "claude-sonnet-5.6",
                        name: "Claude Sonnet 5.6 (via Copilot)",
                        price: Price::Subscription,
                        // Toolset-only, as on the Claude API: computer_20251124
                        // returns a 400 here too.
                        computer_use: CU_TOOLSET,
                        availability: Availability::Current,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    // Demoted with their Claude API rows (2026-12-22): the
                    // parity test asserts `availability` across the two
                    // catalogs, so these two move in the same change or CI
                    // reds with a diff git sees no conflict in (LAC-8375).
                    ModelDefinition {
                        id: "claude-opus-5.5",
                        name: "Claude Opus 5.5 (via Copilot)",
                        price: Price::Subscription,
                        computer_use: CU_TOOLSET,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "claude-sonnet-5.5",
                        name: "Claude Sonnet 5.5 (via Copilot)",
                        price: Price::Subscription,
                        computer_use: CU_TOOLSET,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "claude-haiku-5.5",
                        name: "Claude Haiku 5.5 (via Copilot)",
                        price: Price::Subscription,
                        computer_use: CU_TOOLSET,
                        availability: Availability::Current,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    // Legacy since Haiku 5.5 launched. Availability is a fact
                    // about the model, not about Copilot serving it, so this
                    // row follows the Claude API row.
                    ModelDefinition {
                        id: "claude-haiku-4.5",
                        name: "Claude Haiku 4.5 (via Copilot)",
                        price: Price::Subscription,
                        computer_use: CU_20250124,
                        availability: Availability::Legacy,
                        toolset_ga: false,
                        image_tier: ImageTier::Standard,
                        adaptive_thinking: false,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "claude-opus-5",
                        name: "Claude Opus 5 (via Copilot)",
                        price: Price::Subscription,
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                    ModelDefinition {
                        id: "claude-sonnet-5",
                        name: "Claude Sonnet 5 (via Copilot)",
                        price: Price::Subscription,
                        computer_use: CU_20251124,
                        availability: Availability::Legacy,
                        toolset_ga: true,
                        image_tier: ImageTier::HighResolution,
                        adaptive_thinking: true,
                        server_side_fallback: false,
                        is_recommended: false,
                        router_role: None,
                    },
                ];
                MODELS
            }
        }
    }

    /// Get available models for the provider (derived from model definitions)
    pub fn models(&self) -> Vec<String> {
        self.model_definitions()
            .iter()
            .map(|def| def.id.to_string())
            .collect()
    }

    /// Check if a model supports computer use capabilities
    pub fn model_supports_computer_use(&self, model: &str) -> bool {
        self.computer_use(model).is_supported()
    }

    /// Whether `model` appears in this provider's catalog at all. A configured
    /// model is used verbatim, so settings can still name one Juno has dropped.
    pub fn knows_model(&self, model: &str) -> bool {
        self.model_definitions().iter().any(|def| def.id == model)
    }

    /// The newer model a saved `model` should be ported to, when the catalog
    /// no longer knows it (LAC-6399).
    ///
    /// This is the standing policy for every Claude line, not a Sonnet 4.5
    /// special case: a saved id that has left the catalog moves to the latest
    /// `Current` model of the same line (Sonnet 4.5 to 5.5, Opus 4.5 to 5.5,
    /// and whatever comes after). Removing a row therefore never strands the
    /// person who had it selected, and nothing here names a model.
    ///
    /// `None` means leave the saved choice alone: the catalog knows it, it
    /// is not a Claude id, its line has no `Current` model (Mythos), or it is
    /// not older than that model (a newer id the catalog has not caught up
    /// with is never walked back).
    // Scope: ids shaped `claude-<line>-<version>` (4-5, 5.5). Old-style
    // `claude-3-5-sonnet-...` ids have no line this parser can read, so they are
    // not ported (LAC-6399 review, deliberate). Version segments of six digits or
    // more are treated as date stamps (`model_version`), which holds for every id
    // Anthropic has shipped.
    //
    // Custom ids: Juno has no base-URL override and the picker lists only
    // catalog rows, so a `claude-` id the catalog lacks is a retired or
    // hand-edited one. Unlisted ids on a non-Anthropic/Copilot provider are
    // never touched (see the guard below).
    pub fn port_retired_model(&self, model: &str) -> Option<&'static ModelDefinition> {
        if !matches!(self, Provider::Anthropic | Provider::Copilot) || self.knows_model(model) {
            return None;
        }
        let line = model_line(model)?;
        let saved_version = model_version(model);
        self.model_definitions()
            .iter()
            .find(|def| {
                def.availability == Availability::Current && model_line(def.id) == Some(line)
            })
            .filter(|latest| saved_version < model_version(latest.id))
    }

    /// The image tier `model` accepts. Unknown models get the standard tier:
    /// too small is a worse screenshot, too big is a rejected request.
    pub fn image_tier(&self, model: &str) -> ImageTier {
        self.model_definitions()
            .iter()
            .find(|def| def.id == model)
            .map(|def| def.image_tier.clone())
            .unwrap_or(ImageTier::Standard)
    }

    /// Get model category (ComputerUse or GeneralChat)
    pub fn get_model_category(&self, model: &str) -> ModelCategory {
        if self.model_supports_computer_use(model) {
            ModelCategory::ComputerUse
        } else {
            ModelCategory::GeneralChat
        }
    }

    /// Why `model` cannot drive the computer, phrased for the person using it.
    /// `None` when the model can.
    pub fn computer_use_refusal(&self, model: &str) -> Option<String> {
        if self.model_supports_computer_use(model) {
            return None;
        }
        let name = self
            .model_definitions()
            .iter()
            .find(|def| def.id == model)
            .map(|def| def.name)
            .unwrap_or(model);
        // There is no longer a "capable but Juno cannot send it a tool it
        // accepts" case: Juno sends both the legacy computer tools and the
        // computer_toolset_20260801 toolset, so anything that reaches here is
        // genuinely chat-only or unknown.
        Some(if self.knows_model(model) {
            format!(
                "{} is a chat-only model and cannot control the computer. \
                 Switch to a computer-use model in Settings > AI Provider.",
                name
            )
        } else {
            format!(
                "{} is not a model Juno can drive the computer with. \
                 Pick a current model in Settings > AI Provider.",
                name
            )
        })
    }

    /// Get default model for the provider
    pub fn default_model(&self) -> &'static str {
        // Find the first recommended model, or fallback to the first model
        self.model_definitions()
            .iter()
            .find(|def| def.is_recommended)
            .or_else(|| self.model_definitions().first())
            .map(|def| def.id)
            .unwrap_or_else(|| {
                // Fallback constants if no definitions exist (shouldn't happen)
                match self {
                    Provider::Anthropic => model_ids::CLAUDE_OPUS_5_6,
                    Provider::OpenAI => model_ids::OPENAI_SOL_5_6,
                    Provider::Rig => model_ids::OPENAI_SOL_5_6,
                    Provider::Gemini => model_ids::GEMINI_3_8_FLASH,
                    Provider::ClaudeCli => "sonnet",
                    Provider::CodexCli => "gpt-6-luna",
                    Provider::Copilot => "claude-opus-5.6",
                }
            })
    }

    /// Get provider ID string
    pub fn id(&self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAI => "openai",
            Provider::Rig => "rig",
            Provider::Gemini => "gemini",
            Provider::ClaudeCli => "claude_cli",
            Provider::CodexCli => "codex_cli",
            Provider::Copilot => "copilot",
        }
    }

    /// Get detailed model information with capabilities (derived from model definitions)
    pub fn get_model_info(&self) -> Vec<ModelInfo> {
        self.model_definitions()
            .iter()
            .map(ModelInfo::from)
            .collect()
    }

    /// Check if provider supports computer use capabilities
    /// Whether `model` accepts `thinking: {type: "adaptive"}` on this provider.
    pub fn supports_adaptive_thinking(&self, model: &str) -> bool {
        matches!(self, Provider::Anthropic | Provider::Copilot)
            && self
                .model_definitions()
                .iter()
                .any(|def| def.id == model && def.adaptive_thinking)
    }

    /// Whether `model` accepts the server-side `fallbacks` parameter on this provider.
    pub fn supports_server_side_fallbacks(&self, model: &str) -> bool {
        matches!(self, Provider::Anthropic)
            && self
                .model_definitions()
                .iter()
                .any(|def| def.id == model && def.server_side_fallback)
    }

    /// Whether this provider offers at least one computer-use capable model.
    pub fn supports_computer_use(&self) -> bool {
        self.model_definitions()
            .iter()
            .any(|def| def.supports_computer_use())
    }

    /// The model that holds `role` for the smart-routing beta, if this
    /// provider assigns one.
    pub fn router_model(&self, role: RouterRole) -> Option<&'static ModelDefinition> {
        self.model_definitions()
            .iter()
            .find(|def| def.router_role == Some(role))
    }
}

/// Gemini ids Google has shut down (aistudio deprecations page, read
/// 2026-12-01, LAC-9556). Nothing Juno ships may name one: not a catalog row,
/// not a default, not the image tool. Add an id here the day Google lists a
/// shutdown date for it.
pub const RETIRED_GEMINI_IDS: &[&str] = &[
    "gemini-3.1-flash-image-preview",
    "gemini-3-pro-image-preview",
    "gemini-2.5-flash-image-preview",
    "gemini-2.5-computer-use-preview-10-2025",
];

/// The model line a Claude id belongs to: `claude-sonnet-4-5-20250929` and
/// `claude-sonnet-5` are both `claude-sonnet`. The line is everything before
/// the first `-<digit>`. `None` for anything that is not a Claude id.
fn model_line(id: &str) -> Option<&str> {
    if !id.starts_with("claude-") {
        return None;
    }
    let bytes = id.as_bytes();
    // `-` and the digit after it are ASCII, so the slice is on a char boundary.
    let dash = (0..bytes.len().saturating_sub(1))
        .find(|&i| bytes[i] == b'-' && bytes[i + 1].is_ascii_digit())?;
    Some(&id[..dash])
}

/// The version numbers in a Claude id, oldest-first comparable: `4-5-2025…`
/// is `[4, 5]`, `5.5` is `[5, 5]`. A date stamp (six digits or more) is not a
/// version and is skipped.
fn model_version(id: &str) -> Vec<u32> {
    let rest = model_line(id).map_or("", |line| &id[line.len()..]);
    rest.split(['-', '.'])
        .filter(|seg| seg.len() < 6)
        .filter_map(|seg| seg.parse().ok())
        .collect()
}

/// A person-readable name for a Claude id the catalog no longer carries:
/// `claude-sonnet-4-5-20250929` is `Claude Sonnet 4.5`. The row (and its
/// `name`) is gone by the time this is needed.
pub fn display_name_from_id(id: &str) -> String {
    let Some(line) = model_line(id) else {
        return id.to_string();
    };
    let words: Vec<String> = line
        .split('-')
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        })
        .collect();
    let version: Vec<String> = model_version(id).iter().map(u32::to_string).collect();
    if version.is_empty() {
        return words.join(" ");
    }
    format!("{} {}", words.join(" "), version.join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_tool_type_opus_4_5_remaps_computer() {
        let result = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_OPUS_4_5,
        );
        assert_eq!(result, "computer_20251124");
    }

    #[test]
    fn test_resolve_tool_type_opus_4_5_remaps_editor() {
        let result = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            model_ids::CLAUDE_OPUS_4_5,
        );
        assert_eq!(result, "text_editor_20250728");
    }

    #[test]
    fn test_resolve_tool_type_opus_4_6_remaps() {
        let computer = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_OPUS_4_6,
        );
        assert_eq!(computer, "computer_20251124");

        let editor = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            model_ids::CLAUDE_OPUS_4_6,
        );
        assert_eq!(editor, "text_editor_20250728");
    }

    #[test]
    fn test_resolve_tool_type_older_model_passes_through() {
        // A pre-4.5 legacy model that is in neither special tier array must fall
        // through to Tier 3 (passthrough). Uses a literal retired ID because no
        // active model exercises this branch anymore — it guards the fallthrough
        // for older/unknown models generally.
        let legacy_model = "claude-3-5-sonnet-20241022";

        let computer =
            Provider::Anthropic.resolve_tool_type("computer", "computer_20250124", legacy_model);
        assert_eq!(computer, "computer_20250124");

        let editor = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            legacy_model,
        );
        assert_eq!(editor, "text_editor_20250429");
    }

    #[test]
    fn test_resolve_tool_type_bash_unchanged_for_all_models() {
        let opus_45 = Provider::Anthropic.resolve_tool_type(
            "bash",
            "bash_20250124",
            model_ids::CLAUDE_OPUS_4_5,
        );
        assert_eq!(opus_45, "bash_20250124");

        // A legacy passthrough model must also leave bash untouched.
        let legacy = Provider::Anthropic.resolve_tool_type(
            "bash",
            "bash_20250124",
            "claude-3-5-sonnet-20241022",
        );
        assert_eq!(legacy, "bash_20250124");
    }

    #[test]
    fn test_resolve_tool_type_haiku_4_5_remaps_editor_only() {
        // Haiku 4.5 needs new editor but keeps old computer type
        let computer = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_HAIKU_4_5,
        );
        assert_eq!(
            computer, "computer_20250124",
            "Haiku 4.5 should keep old computer type"
        );

        let editor = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            model_ids::CLAUDE_HAIKU_4_5,
        );
        assert_eq!(
            editor, "text_editor_20250728",
            "Haiku 4.5 should use new editor type"
        );
    }

    #[test]
    fn test_resolve_tool_type_opus_4_8_remaps() {
        let computer = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_OPUS_4_8,
        );
        assert_eq!(computer, "computer_20251124");

        let editor = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            model_ids::CLAUDE_OPUS_4_8,
        );
        assert_eq!(editor, "text_editor_20250728");
    }

    #[test]
    fn test_resolve_tool_type_sonnet_5_remaps() {
        let computer = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_SONNET_5,
        );
        // Toolset-GA, but it also accepts the cheaper legacy tool, so that is
        // what Juno sends. Only the current lineup (Fable 5.2, Opus 5.5,
        // Sonnet 5.5, Haiku 5.5) takes the toolset, because those four accept
        // no earlier tool type.
        assert_eq!(computer, "computer_20251124");

        let editor = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            model_ids::CLAUDE_SONNET_5,
        );
        assert_eq!(editor, "text_editor_20250728");
    }

    #[test]
    fn test_resolve_tool_type_opus_5_remaps() {
        let computer = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_OPUS_5,
        );
        // Toolset-GA, but it also accepts the cheaper legacy tool, so that is
        // what Juno sends. Only the current lineup (Fable 5.2, Opus 5.5,
        // Sonnet 5.5, Haiku 5.5) takes the toolset, because those four accept
        // no earlier tool type.
        assert_eq!(computer, "computer_20251124");

        let editor = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            model_ids::CLAUDE_OPUS_5,
        );
        assert_eq!(editor, "text_editor_20250728");
    }

    /// Copilot serves the same Claude models under its own IDs. Whatever the
    /// Claude API rows say a model can do, the Copilot row for that model must
    /// say too: a disagreement means one catalog was edited without the other.
    #[test]
    fn copilot_rows_agree_with_the_same_models_on_the_claude_api() {
        let pairs = [
            ("claude-opus-5.6", model_ids::CLAUDE_OPUS_5_6),
            ("claude-sonnet-5.6", model_ids::CLAUDE_SONNET_5_6),
            ("claude-opus-5.5", model_ids::CLAUDE_OPUS_5_5),
            ("claude-sonnet-5.5", model_ids::CLAUDE_SONNET_5_5),
            ("claude-haiku-5.5", model_ids::CLAUDE_HAIKU_5_5),
            ("claude-haiku-4.5", model_ids::CLAUDE_HAIKU_4_5),
            ("claude-opus-5", model_ids::CLAUDE_OPUS_5),
            ("claude-sonnet-5", model_ids::CLAUDE_SONNET_5),
        ];
        let find = |provider: &Provider, id: &str| {
            provider
                .model_definitions()
                .iter()
                .find(|def| def.id == id)
                .cloned()
                .unwrap_or_else(|| panic!("{id} missing from {}", provider.id()))
        };
        for (copilot_id, anthropic_id) in pairs {
            let copilot = find(&Provider::Copilot, copilot_id);
            let claude = find(&Provider::Anthropic, anthropic_id);
            assert_eq!(copilot.computer_use, claude.computer_use, "{copilot_id}");
            assert_eq!(copilot.toolset_ga, claude.toolset_ga, "{copilot_id}");
            assert_eq!(copilot.image_tier, claude.image_tier, "{copilot_id}");
            assert_eq!(
                copilot.adaptive_thinking, claude.adaptive_thinking,
                "{copilot_id}"
            );
            assert_eq!(copilot.availability, claude.availability, "{copilot_id}");
        }

        // Every Copilot row is either checked above or named here with the
        // reason, so a row added later cannot go unchecked. Empty since the
        // Claude API catalog gained its Haiku 5.5 row (2026-11-16, LAC-8375);
        // keep the mechanism, so the next Copilot-only model has a sanctioned
        // place to be declared instead of this assertion being weakened.
        const UNPAIRED: &[&str] = &[];
        for def in Provider::Copilot.model_definitions() {
            assert!(
                pairs.iter().any(|(copilot_id, _)| *copilot_id == def.id)
                    || UNPAIRED.contains(&def.id),
                "{} has no Claude API row to agree with",
                def.id
            );
        }
    }

    /// Copilot answers `fallbacks` with a 400 ("Extra inputs are not
    /// permitted") and bills premium requests against the plan, not tokens.
    #[test]
    fn copilot_sends_no_fallbacks_and_bills_the_plan() {
        for def in Provider::Copilot.model_definitions() {
            assert!(!def.server_side_fallback, "{}", def.name);
            assert!(
                !Provider::Copilot.supports_server_side_fallbacks(def.id),
                "{}",
                def.name
            );
            assert!(matches!(def.price, Price::Subscription), "{}", def.name);
            assert!(def.supports_computer_use(), "{}", def.name);
        }
        assert_eq!(Provider::Copilot.default_model(), "claude-opus-5.6");
        assert_eq!(
            Provider::from_str("github_copilot"),
            Some(Provider::Copilot)
        );
        assert_eq!(
            Provider::from_str(Provider::Copilot.as_str()),
            Some(Provider::Copilot)
        );
    }

    /// The bug this guards: #580 shipped `claude-opus-5` as the recommended
    /// default, and Anthropic had already moved Opus 5 to "Legacy models
    /// (still available)". No provider may ever default to a legacy model
    /// again — for any provider, not just Anthropic.
    #[test]
    fn no_provider_defaults_to_a_legacy_model() {
        for provider in [
            Provider::Anthropic,
            Provider::OpenAI,
            Provider::Rig,
            Provider::Gemini,
            Provider::ClaudeCli,
            Provider::CodexCli,
            Provider::Copilot,
        ] {
            let default = provider
                .model_definitions()
                .iter()
                .find(|def| def.id == provider.default_model())
                .unwrap_or_else(|| panic!("{}'s default must be in its catalog", provider.id()));

            assert_eq!(
                default.availability,
                Availability::Current,
                "{} defaults to {}, which the provider lists as legacy",
                provider.id(),
                default.id
            );
        }
    }

    /// And Juno's own constraint on top of that: the Anthropic default must be
    /// a model Juno can actually drive the desktop with. Opus 5.6 is the
    /// current lineup's headline model and the default for computer use.
    #[test]
    fn anthropic_default_can_drive_the_computer() {
        assert_eq!(
            Provider::Anthropic.default_model(),
            model_ids::CLAUDE_OPUS_5_6
        );
        assert!(
            Provider::Anthropic.model_supports_computer_use(Provider::Anthropic.default_model()),
            "a desktop-automation app must not default to a model it cannot drive the desktop with"
        );
    }

    /// Claude Opus 5.6 accepts computer use ONLY through the toolset on the
    /// Claude API — `computer_20251124` returns a 400. The docs name this model
    /// as the example: "Upgrade it before you move to a model, such as Claude
    /// Opus 5.6, that accepts the `computer_toolset_20260801` toolset but not
    /// your version" (computer-use-tool, verified live 2026-12-22), and the
    /// `computer_20251124` row of Earlier tool versions does not list it. It is
    /// Juno's default, so it must resolve to the toolset type with no beta flag.
    #[test]
    fn opus_5_6_drives_the_computer_through_the_toolset() {
        let def = Provider::Anthropic
            .model_definitions()
            .iter()
            .find(|def| def.id == model_ids::CLAUDE_OPUS_5_6)
            .expect("Claude Opus 5.6 must be in the catalog");

        assert_eq!(def.availability, Availability::Current);
        assert!(def.toolset_ga);
        assert_eq!(
            def.computer_use,
            ComputerUse::AnthropicTool(ApiVersion::ComputerToolset20260801)
        );
        assert!(def.uses_computer_toolset());
        assert!(def.adaptive_thinking);
        assert!(def.server_side_fallback);
        assert_eq!(def.image_tier, ImageTier::HighResolution);

        // It is drivable, and the toolset is what reaches the wire.
        assert!(Provider::Anthropic.model_supports_computer_use(model_ids::CLAUDE_OPUS_5_6));
        assert!(Provider::Anthropic.uses_computer_toolset(model_ids::CLAUDE_OPUS_5_6));
        assert_eq!(
            Provider::Anthropic.computer_toolset_name(model_ids::CLAUDE_OPUS_5_6),
            Some("computer")
        );
        // GA: a beta flag here would name a tool version the request does not
        // contain.
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(model_ids::CLAUDE_OPUS_5_6),
            None
        );
        assert_eq!(
            Provider::Anthropic.resolve_tool_type(
                "computer",
                "computer_20251124",
                model_ids::CLAUDE_OPUS_5_6
            ),
            "computer_toolset_20260801",
            "the legacy type it would otherwise send is exactly what it 400s on"
        );

        // Nothing to refuse any more.
        assert_eq!(
            Provider::Anthropic.computer_use_refusal(model_ids::CLAUDE_OPUS_5_6),
            None
        );
    }

    /// Claude Sonnet 5.6 is toolset-only like its Opus sibling: the
    /// computer-use page lists it under Availability as GA on the toolset and
    /// omits it from the `computer_20251124` row of Earlier tool versions
    /// (verified live 2026-12-22). This used to cite "Claude 5.5 and later
    /// models support computer use only through the computer_toolset_20260801
    /// toolset", a sentence no longer on the page stating a generation rule
    /// Fable 5.2 already falsified. It must behave exactly like Opus 5.6 on the
    /// wire, and unlike Sonnet 5, it is fallback-capable.
    #[test]
    fn sonnet_5_6_drives_the_computer_through_the_toolset() {
        let def = Provider::Anthropic
            .model_definitions()
            .iter()
            .find(|def| def.id == model_ids::CLAUDE_SONNET_5_6)
            .expect("Claude Sonnet 5.6 must be in the catalog");

        assert_eq!(def.availability, Availability::Current);
        assert!(def.toolset_ga);
        assert_eq!(
            def.computer_use,
            ComputerUse::AnthropicTool(ApiVersion::ComputerToolset20260801)
        );
        assert!(def.uses_computer_toolset());
        assert!(def.adaptive_thinking);
        assert!(def.server_side_fallback);
        assert_eq!(def.image_tier, ImageTier::HighResolution);

        assert!(Provider::Anthropic.model_supports_computer_use(model_ids::CLAUDE_SONNET_5_6));
        assert!(Provider::Anthropic.uses_computer_toolset(model_ids::CLAUDE_SONNET_5_6));
        assert_eq!(
            Provider::Anthropic.computer_toolset_name(model_ids::CLAUDE_SONNET_5_6),
            Some("computer")
        );
        // GA: no computer-use beta flag.
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(model_ids::CLAUDE_SONNET_5_6),
            None
        );
        assert_eq!(
            Provider::Anthropic.resolve_tool_type(
                "computer",
                "computer_20251124",
                model_ids::CLAUDE_SONNET_5_6
            ),
            "computer_toolset_20260801",
            "the legacy type it would otherwise send is exactly what it 400s on"
        );
        assert_eq!(
            Provider::Anthropic.computer_use_refusal(model_ids::CLAUDE_SONNET_5_6),
            None
        );
    }

    #[test]
    fn test_resolve_tool_type_fable_5_1_remaps() {
        let computer = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_FABLE_5_1,
        );
        // Toolset-GA, but it also accepts the cheaper legacy tool, so that is
        // what Juno sends. Only the current lineup (Fable 5.2, Opus 5.5,
        // Sonnet 5.5, Haiku 5.5) takes the toolset, because those four accept
        // no earlier tool type.
        assert_eq!(computer, "computer_20251124");
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(model_ids::CLAUDE_FABLE_5_1),
            Some("computer-use-2025-11-24")
        );
    }

    #[test]
    fn test_adaptive_thinking_and_fallback_capabilities() {
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_FABLE_5_2));
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_FABLE_5_1));
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_OPUS_5_6));
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_SONNET_5_6));
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_OPUS_5_5));
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_SONNET_5_5));
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_OPUS_5));
        // The Haiku line crossed this axis: `budget_tokens` is a 400 on
        // Haiku 5.5, where it was the only thinking mode Haiku 4.5 took.
        assert!(Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_HAIKU_5_5));
        assert!(!Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_HAIKU_4_5));
        assert!(!Provider::Anthropic.supports_adaptive_thinking(model_ids::CLAUDE_OPUS_4_5));

        // The models that accept the `fallbacks` parameter, from the
        // Availability section of
        // <https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback/server-side-fallback>
        // (read live 2026-12-22): Fable 5.2, Mythos 5.2, Fable 5.1, Mythos 5.1,
        // Fable 5, Opus 5.6, Opus 5.5, Opus 5, Sonnet 5.6, Sonnet 5.5 —
        // intersected with Juno's catalog below.
        //
        // Carve-out on the two newest, which is why "accepts the parameter" and
        // "retries the refusal" are not the same claim: on Opus 5.6 and Sonnet
        // 5.6 a `general_harms` or `reasoning_extraction` refusal is never
        // retried even when fallback models are named. The parameter is still
        // accepted, so the field stays true; it simply covers fewer refusals.
        for id in [
            model_ids::CLAUDE_FABLE_5_2,
            model_ids::CLAUDE_FABLE_5_1,
            model_ids::CLAUDE_FABLE_5,
            model_ids::CLAUDE_OPUS_5_6,
            model_ids::CLAUDE_OPUS_5_5,
            model_ids::CLAUDE_OPUS_5,
            model_ids::CLAUDE_SONNET_5_6,
            model_ids::CLAUDE_SONNET_5_5,
        ] {
            assert!(
                Provider::Anthropic.supports_server_side_fallbacks(id),
                "{id}"
            );
        }
        // Sonnet 5 is NOT in that list — only Sonnet 5.5 gained the classifier.
        //
        // Haiku 5.5 is the trap: it IS on the refusals page, because it has
        // safety classifiers, and it still has no server-side fallback. That
        // page says so in words — `fallbacks: "default"` leaves a decline
        // standing, and a list of fallback models returns a 400 — so reading
        // the page's model list as the `fallbacks` accept list is wrong for
        // exactly this one row.
        for id in [
            model_ids::CLAUDE_HAIKU_5_5,
            model_ids::CLAUDE_SONNET_5,
            model_ids::CLAUDE_OPUS_4_8,
        ] {
            assert!(
                !Provider::Anthropic.supports_server_side_fallbacks(id),
                "{id}"
            );
        }
        assert!(!Provider::OpenAI.supports_adaptive_thinking(model_ids::CLAUDE_FABLE_5_1));
    }

    #[test]
    fn test_resolve_tool_type_fable_5_remaps() {
        let computer = Provider::Anthropic.resolve_tool_type(
            "computer",
            "computer_20250124",
            model_ids::CLAUDE_FABLE_5,
        );
        // Toolset-GA, but it also accepts the cheaper legacy tool, so that is
        // what Juno sends. Only the current lineup (Fable 5.2, Opus 5.5,
        // Sonnet 5.5, Haiku 5.5) takes the toolset, because those four accept
        // no earlier tool type.
        assert_eq!(computer, "computer_20251124");

        let editor = Provider::Anthropic.resolve_tool_type(
            "str_replace_based_edit_tool",
            "text_editor_20250429",
            model_ids::CLAUDE_FABLE_5,
        );
        assert_eq!(editor, "text_editor_20250728");
    }

    #[test]
    fn test_resolve_tool_type_non_anthropic_passes_through() {
        let result =
            Provider::OpenAI.resolve_tool_type("computer", "computer_20250124", "some-model");
        assert_eq!(result, "computer_20250124");
    }

    // --- capability declaration: the single source of truth ---

    /// The catalog must match Anthropic's docs on all four axes. If Anthropic
    /// moves a model, this is the test that should fail.
    ///
    /// Lifecycle:    the "Latest models" table at
    ///               <https://platform.claude.com/docs/en/about-claude/models/overview>
    ///               (the second section is now "All models", which lists the
    ///               current four as well, so it is not the legacy list)
    /// Tool version: <https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool#earlier-tool-versions>
    /// Toolset GA:   the **Availability** section of that same page (the row
    ///               whose Status is "Available", not "Beta"). NOT the
    ///               `supportedModels` frontmatter, which is the page's general
    ///               computer-use list and still carries Haiku 4.5, Opus 4.7,
    ///               Opus 4.6, Sonnet 4.6 and Opus 4.5 — every one of which
    ///               400s on the toolset (re-verified 2026-12-22).
    /// Image tier:   <https://platform.claude.com/docs/en/build-with-claude/vision#evaluate-image-size>
    #[test]
    fn anthropic_catalog_matches_the_documented_tables() {
        // "Latest models" — the whole current lineup, and all of it is in
        // Juno's catalog. Verified live 2026-11-16 (LAC-8375).
        let current_lineup = [
            model_ids::CLAUDE_FABLE_5_2,
            model_ids::CLAUDE_OPUS_5_6,
            model_ids::CLAUDE_SONNET_5_6,
            model_ids::CLAUDE_HAIKU_5_5,
        ];

        // Haiku 4.5 is the one model Juno offers that the docs list under
        // `computer_20250124`; every other one is on a later tool version.
        let earlier_tool = [model_ids::CLAUDE_HAIKU_4_5];

        // The models Juno actually SENDS the toolset to: the ones that accept
        // no earlier tool type, so the toolset's ~2x input-token overhead buys
        // the only working path.
        //
        // This list is read NEGATIVELY off the `computer_20251124` row of
        // Earlier tool versions — a model absent from that row and GA under
        // Availability accepts nothing earlier. The sentence this comment used
        // to quote ("Claude Fable 5.2, Claude Mythos 5.2, Claude Opus 5.5 ...
        // support computer use through the computer_toolset_20260801 toolset")
        // is **no longer on the page** (0 occurrences, 2026-12-22), so the
        // negative read is the one that survives a restructure. As of
        // 2026-12-22 that row names Fable 5.1, Mythos 5.1, Fable 5, Mythos 5,
        // Opus 5, Sonnet 5, Opus 4.8, Opus 4.7, Opus 4.6, Sonnet 4.6 and Opus
        // 4.5, and none of the six below.
        //
        // Note this is NOT the same set as `current_lineup` any more: Opus 5.5
        // and Sonnet 5.5 went legacy on 2026-12-22 and are still toolset-only.
        // Lifecycle and request shape are independent axes (#580).
        //
        // Opus 5.5 was additionally wire-verified 2026-09-22 (it returned "does
        // not support tool types: computer_20251124"); every other toolset-GA
        // model returned HTTP 200 for the legacy tool.
        let toolset_only = [
            model_ids::CLAUDE_FABLE_5_2,
            model_ids::CLAUDE_OPUS_5_6,
            model_ids::CLAUDE_SONNET_5_6,
            model_ids::CLAUDE_HAIKU_5_5,
            model_ids::CLAUDE_OPUS_5_5,
            model_ids::CLAUDE_SONNET_5_5,
        ];

        // The Availability section's "Available" row for the Claude API,
        // intersected with what Juno offers — the documented capability, which
        // is broader than what Juno sends. (That row also lists Mythos 5,
        // Mythos 5.1 and Mythos 5.2, which are limited-availability and not in
        // Juno's catalog.) Read live 2026-12-22.
        //
        // Do NOT take this from the page's `supportedModels` frontmatter: that
        // is its general computer-use list and includes Haiku 4.5, Opus 4.7,
        // Opus 4.6, Sonnet 4.6 and Opus 4.5, none of which take the toolset.
        let toolset_ga = [
            model_ids::CLAUDE_FABLE_5_2,
            model_ids::CLAUDE_FABLE_5_1,
            model_ids::CLAUDE_OPUS_5_6,
            model_ids::CLAUDE_SONNET_5_6,
            model_ids::CLAUDE_OPUS_5_5,
            model_ids::CLAUDE_SONNET_5_5,
            model_ids::CLAUDE_HAIKU_5_5,
            model_ids::CLAUDE_SONNET_5,
            model_ids::CLAUDE_FABLE_5,
            model_ids::CLAUDE_OPUS_5,
            model_ids::CLAUDE_OPUS_4_8,
        ];

        // "High-resolution | Claude 4.7 and later models". Opus 4.7 is legacy
        // on lifecycle but high-resolution on image tier. Haiku 5.5 is here and
        // Haiku 4.5 is not: the Haiku 5.5 migration guide says so outright
        // ("Claude Haiku 5.5 uses the high-resolution image tier ... Claude
        // Haiku 4.5 and earlier Haiku models use the standard tier"), so the
        // same screenshot costs about 2.5x the visual tokens across that
        // boundary.
        let high_res = [
            model_ids::CLAUDE_FABLE_5_2,
            model_ids::CLAUDE_FABLE_5_1,
            model_ids::CLAUDE_OPUS_5_6,
            model_ids::CLAUDE_SONNET_5_6,
            model_ids::CLAUDE_OPUS_5_5,
            model_ids::CLAUDE_SONNET_5_5,
            model_ids::CLAUDE_HAIKU_5_5,
            model_ids::CLAUDE_SONNET_5,
            model_ids::CLAUDE_FABLE_5,
            model_ids::CLAUDE_OPUS_5,
            model_ids::CLAUDE_OPUS_4_8,
            model_ids::CLAUDE_OPUS_4_7,
        ];

        for id in current_lineup {
            assert!(
                Provider::Anthropic.knows_model(id),
                "{id} is in the current lineup but missing from the catalog"
            );
        }

        for def in Provider::Anthropic.model_definitions() {
            let expected_computer_use = if toolset_only.contains(&def.id) {
                ComputerUse::AnthropicTool(ApiVersion::ComputerToolset20260801)
            } else if earlier_tool.contains(&def.id) {
                ComputerUse::AnthropicTool(ApiVersion::Computer20250124)
            } else {
                ComputerUse::AnthropicTool(ApiVersion::Computer20251124)
            };
            assert_eq!(
                def.computer_use, expected_computer_use,
                "{} declares the wrong computer-use tool version",
                def.name
            );

            let expected_availability = if current_lineup.contains(&def.id) {
                Availability::Current
            } else {
                Availability::Legacy
            };
            assert_eq!(
                def.availability, expected_availability,
                "{} declares the wrong availability",
                def.name
            );

            assert_eq!(
                def.toolset_ga,
                toolset_ga.contains(&def.id),
                "{} declares the wrong computer_toolset_20260801 GA status",
                def.name
            );

            // The citation bounds the behaviour in one direction: Juno may
            // only send the toolset to a model Anthropic lists as toolset-GA.
            // The converse is deliberately NOT asserted — most toolset-GA
            // models also accept `computer_20251124`, and Juno prefers it
            // because the toolset costs roughly 2x the input-token overhead
            // (4,530 vs 2,152 on an identical request, measured 2026-09-22).
            // Only a model with no legacy option is worth that.
            if def.uses_computer_toolset() {
                assert!(
                    def.toolset_ga,
                    "{} sends the toolset but is not documented as toolset-GA",
                    def.name
                );
            }

            let expected_tier = if high_res.contains(&def.id) {
                ImageTier::HighResolution
            } else {
                ImageTier::Standard
            };
            assert_eq!(
                def.image_tier, expected_tier,
                "{} declares the wrong image tier",
                def.name
            );
        }
    }

    /// Haiku 5.5 is the first catalog row priced by prompt length, so the
    /// long-context tier is no longer dead machinery. Every figure here is from
    /// the live pricing page (verified 2026-11-16): base $0.10 / $0.50 with
    /// $0.01 cache reads and $0.125 5-minute cache writes, and 5x all four
    /// above a 100,000-token prompt.
    ///
    /// Cache reads dominate a computer-use turn, so that one rate is the
    /// load-bearing number; a cached catalog once reported Sonnet 5.5's at
    /// double the published figure (LAC-3106, LAC-4127).
    #[test]
    fn haiku_5_5_is_the_one_row_priced_by_prompt_length() {
        let tiered: Vec<_> = Provider::Anthropic
            .model_definitions()
            .iter()
            .filter(
                |def| matches!(&def.price, Price::Metered(rates) if rates.long_context.is_some()),
            )
            .map(|def| def.id)
            .collect();
        assert_eq!(
            tiered,
            vec![model_ids::CLAUDE_HAIKU_5_5],
            "only Haiku 5.5 is priced by prompt length; every other current model \
             includes the full 1M window at standard pricing"
        );

        let def = Provider::Anthropic
            .model_definitions()
            .iter()
            .find(|def| def.id == model_ids::CLAUDE_HAIKU_5_5)
            .expect("Haiku 5.5 must be in the catalog");
        let Price::Metered(rates) = &def.price else {
            panic!("Haiku 5.5 is metered, not a subscription seat");
        };
        assert_eq!(
            (
                rates.input,
                rates.output,
                rates.cache_read,
                rates.cache_write
            ),
            (0.10, 0.50, 0.01, 0.125)
        );
        let long = rates
            .long_context
            .as_ref()
            .expect("the filter above already matched on this");
        assert_eq!(long.threshold_tokens, 100_000);
        assert_eq!(
            (long.input, long.output, long.cache_read, long.cache_write),
            (0.50, 2.50, 0.05, 0.625)
        );
    }

    /// Which computer-use shape each model gets, asserted per model, because
    /// #580 derived it from a lifecycle label and made a legacy model the
    /// default. This test owns the tool-version axis only; the independence of
    /// `availability` and `toolset_ga` is asserted by the three tests below
    /// (`lifecycle_is_not_inferred_from_toolset_ga`,
    /// `toolset_ga_is_not_inferred_from_a_legacy_lifecycle` and the
    /// `every_current_model_is_toolset_ga_today` census), which is also where
    /// the one empty cell of that 2x2 is recorded.
    #[test]
    fn the_toolset_path_is_selected_per_model_and_leaves_the_rest_alone() {
        for (model, expected_type, expected_flag) in [
            (
                model_ids::CLAUDE_OPUS_5_6,
                "computer_toolset_20260801",
                None,
            ),
            // The whole current lineup is toolset-only on the Claude API, and
            // the toolset is GA, so none of these sends a beta flag.
            (
                model_ids::CLAUDE_SONNET_5_6,
                "computer_toolset_20260801",
                None,
            ),
            (
                model_ids::CLAUDE_FABLE_5_2,
                "computer_toolset_20260801",
                None,
            ),
            (
                model_ids::CLAUDE_HAIKU_5_5,
                "computer_toolset_20260801",
                None,
            ),
            // Legacy since 2026-12-22 and STILL toolset-only: a demotion moves
            // the lifecycle axis and leaves the request shape alone. The
            // "whole current lineup" comment above is no longer the whole
            // toolset-only set, which is the #580 conflation in reverse.
            (
                model_ids::CLAUDE_OPUS_5_5,
                "computer_toolset_20260801",
                None,
            ),
            (
                model_ids::CLAUDE_SONNET_5_5,
                "computer_toolset_20260801",
                None,
            ),
            // Toolset-GA, but they accept the cheaper legacy tool too, so
            // that is the path Juno picks for them.
            (
                model_ids::CLAUDE_FABLE_5_1,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_SONNET_5,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_FABLE_5,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_OPUS_5,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_OPUS_4_8,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_OPUS_4_7,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_OPUS_4_6,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_SONNET_4_6,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_OPUS_4_5,
                "computer_20251124",
                Some("computer-use-2025-11-24"),
            ),
            (
                model_ids::CLAUDE_HAIKU_4_5,
                "computer_20250124",
                Some("computer-use-2025-01-24"),
            ),
        ] {
            let uses_toolset = expected_type == "computer_toolset_20260801";
            assert_eq!(
                Provider::Anthropic.uses_computer_toolset(model),
                uses_toolset,
                "{model} picked the wrong path"
            );
            assert_eq!(
                Provider::Anthropic.resolve_tool_type("computer", expected_type, model),
                expected_type,
                "{model} resolved the wrong computer tool type"
            );
            assert_eq!(
                Provider::Anthropic.computer_use_beta_flag(model),
                expected_flag,
                "{model} sent the wrong beta flag"
            );
            assert_eq!(
                Provider::Anthropic.computer_toolset_name(model),
                if uses_toolset { Some("computer") } else { None },
                "{model} reported the wrong toolset name"
            );

            // The editor and bash tools are identical on both paths.
            assert_eq!(
                Provider::Anthropic.resolve_tool_type(
                    "str_replace_based_edit_tool",
                    "text_editor_20250728",
                    model
                ),
                "text_editor_20250728"
            );
            assert_eq!(
                Provider::Anthropic.resolve_tool_type("bash", "bash_20250124", model),
                "bash_20250124"
            );

            // Every Anthropic model drives the computer; none is chat-only now
            // that the toolset placeholder is gone.
            assert!(Provider::Anthropic.model_supports_computer_use(model));
        }
    }

    /// Providers that drive the desktop with Juno's own function tools have no
    /// Anthropic tool version at all, so a `Current` lifecycle can never pull
    /// them onto the toolset path.
    #[test]
    fn function_tool_providers_are_never_on_the_toolset_path() {
        for provider in [
            Provider::OpenAI,
            Provider::Gemini,
            Provider::Rig,
            Provider::ClaudeCli,
            Provider::CodexCli,
        ] {
            for def in provider.model_definitions() {
                assert!(
                    !def.uses_computer_toolset(),
                    "{} on {:?} must not claim the Anthropic toolset",
                    def.name,
                    provider
                );
                assert!(!def.toolset_ga, "{} must not record toolset GA", def.name);
                assert!(!provider.uses_computer_toolset(def.id));
                assert_eq!(provider.computer_toolset_name(def.id), None);
            }
        }
    }

    /// An unknown model falls back to the legacy path, never the toolset. Too
    /// old a tool version degrades; a toolset the model does not support is a
    /// hard rejection.
    #[test]
    fn an_unknown_model_does_not_get_the_toolset() {
        assert!(!Provider::Anthropic.uses_computer_toolset("claude-does-not-exist"));
        assert_eq!(
            Provider::Anthropic.computer_toolset_name("claude-does-not-exist"),
            None
        );
    }

    fn anthropic_model(id: &str) -> &'static ModelDefinition {
        Provider::Anthropic
            .model_definitions()
            .iter()
            .find(|def| def.id == id)
            .expect("model must be in the catalog")
    }

    /// Fable 5.2 replaced Fable 5.1 in the current lineup, and the request
    /// shape moved with it: one field changed and four deliberately did not.
    /// A version bump that copied the old row forward would keep sending
    /// `computer_20251124`, which Fable 5.2 answers with a 400.
    ///
    /// Ported from PR #963 (LAC-7413, the 2026-11-09 weekly check) via
    /// LAC-8416. Two independent readings of the same live docs produced the
    /// same row, which is stronger evidence than either reading alone.
    /// Negative controls recorded on #963, not re-run here: mutating Fable
    /// 5.2's `CU_TOOLSET` to `CU_20251124` reds this test (M1).
    #[test]
    fn fable_5_2_is_not_a_point_upgrade_of_fable_5_1() {
        let new = anthropic_model(model_ids::CLAUDE_FABLE_5_2);
        let old = anthropic_model(model_ids::CLAUDE_FABLE_5_1);

        assert_eq!(new.availability, Availability::Current);
        assert_eq!(old.availability, Availability::Legacy);

        // The one field that moved. Fable 5.1 accepts computer use BOTH ways
        // and Juno sends it the cheaper legacy tool; Fable 5.2 accepts only
        // the toolset.
        assert_eq!(
            new.computer_use,
            ComputerUse::AnthropicTool(ApiVersion::ComputerToolset20260801)
        );
        assert_eq!(
            old.computer_use,
            ComputerUse::AnthropicTool(ApiVersion::Computer20251124)
        );
        assert_eq!(
            Provider::Anthropic.resolve_tool_type(
                "computer",
                "computer_20251124",
                model_ids::CLAUDE_FABLE_5_2
            ),
            "computer_toolset_20260801",
            "the tool version a generation test would pick is exactly what Fable 5.2 400s on"
        );
        // GA, so no beta header — where Fable 5.1 still needs one.
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(model_ids::CLAUDE_FABLE_5_2),
            None
        );
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(model_ids::CLAUDE_FABLE_5_1),
            Some("computer-use-2025-11-24")
        );
        assert_eq!(
            Provider::Anthropic.computer_toolset_name(model_ids::CLAUDE_FABLE_5_2),
            Some("computer")
        );

        // The four that did NOT move. Checked, not inherited.
        assert!(new.toolset_ga && old.toolset_ga);
        assert_eq!(new.image_tier, ImageTier::HighResolution);
        assert_eq!(old.image_tier, ImageTier::HighResolution);
        assert!(new.adaptive_thinking && old.adaptive_thinking);
        assert!(new.server_side_fallback && old.server_side_fallback);

        // The current Opus stays the recommended default: the overview says
        // "start with Claude Opus 5.6", and Fable 5.2 is the escalation for
        // demanding reasoning, at 2x the input price.
        assert!(!new.is_recommended);
        assert_eq!(
            Provider::Anthropic.default_model(),
            model_ids::CLAUDE_OPUS_5_6
        );
    }

    /// Haiku 5.5 crossed four axes at once, not just the version number. A
    /// find-and-replace of the model ID would have shipped the legacy tool
    /// version, the wrong screenshot resolution, `budget_tokens` on an
    /// adaptive-thinking model, and `fallbacks` on the one current model that
    /// returns a 400 for it.
    ///
    /// Ported from PR #963 (LAC-7413) via LAC-8416. Negative controls recorded
    /// on #963, not re-run here: flipping `toolset_ga` true -> false reds this
    /// test (M2), and moving `long_output` 2.50 -> 2.60 reds the price parity
    /// test (M3).
    #[test]
    fn haiku_5_5_is_not_a_point_upgrade_of_haiku_4_5() {
        let new = anthropic_model(model_ids::CLAUDE_HAIKU_5_5);
        let old = anthropic_model(model_ids::CLAUDE_HAIKU_4_5);

        assert_eq!(new.availability, Availability::Current);
        assert_eq!(old.availability, Availability::Legacy);

        // 1. Computer use: toolset-only, where Haiku 4.5 is on the oldest tool
        //    version Juno sends. Sending `computer_20250124` here is a 400.
        assert_eq!(
            new.computer_use,
            ComputerUse::AnthropicTool(ApiVersion::ComputerToolset20260801)
        );
        assert_eq!(
            old.computer_use,
            ComputerUse::AnthropicTool(ApiVersion::Computer20250124)
        );
        assert!(new.toolset_ga);
        assert_eq!(
            Provider::Anthropic.resolve_tool_type(
                "computer",
                "computer_20250124",
                model_ids::CLAUDE_HAIKU_5_5
            ),
            "computer_toolset_20260801",
            "the legacy type it would otherwise inherit is exactly what it 400s on"
        );
        // GA means no beta flag, where Haiku 4.5 still needs its own.
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(model_ids::CLAUDE_HAIKU_5_5),
            None
        );
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(model_ids::CLAUDE_HAIKU_4_5),
            Some("computer-use-2025-01-24")
        );
        assert_eq!(
            Provider::Anthropic.computer_toolset_name(model_ids::CLAUDE_HAIKU_5_5),
            Some("computer")
        );

        // 2. Image tier: high-resolution, so screenshots capture at 2576 px.
        assert_eq!(new.image_tier, ImageTier::HighResolution);
        assert_eq!(old.image_tier, ImageTier::Standard);

        // 3. Adaptive thinking: on, where Haiku 4.5 takes `budget_tokens`.
        assert!(new.adaptive_thinking);
        assert!(!old.adaptive_thinking);

        // 4. Classifiers without server-side fallback. Sending `fallbacks` to
        //    this model returns a 400, so this must stay false even though the
        //    refusals page lists it among the models that can decline.
        assert!(!new.server_side_fallback);

        // It is not the recommended default — Opus 5.6 is, and a cheap routing
        // model becoming the default is the #580 shape in reverse.
        assert!(!new.is_recommended);
        assert_eq!(
            Provider::Anthropic.default_model(),
            model_ids::CLAUDE_OPUS_5_6
        );
    }

    /// `toolset_ga` is a citation; `computer_use` is the wire format. This is
    /// the guard that keeps the two from drifting, and the implication runs
    /// one way only: a row that declares `computer_toolset_20260801` must be
    /// toolset-GA, because Anthropic answers 400 to a toolset request from a
    /// model that does not support it. A row that is GA and still declares an
    /// earlier version is correct and deliberate, since the toolset costs
    /// roughly 2x the input-token overhead on every request.
    ///
    /// Both comments that cite this test by name (the `toolset_ga` field docs
    /// and `model_definitions`) predate the test itself, and CLAUDE.md
    /// asserted it existed too. All three described a guard nobody had
    /// written. Until LAC-8406 the only coverage was the enumerated table in
    /// `the_toolset_path_is_selected_per_model_and_leaves_the_rest_alone`,
    /// which protects exactly the models someone remembered to list, so a
    /// newly added row was unguarded by construction. The weekly model check
    /// adds rows, which is why it is the one that had to notice.
    ///
    /// Anthropic and Copilot are the only providers that can reach the
    /// toolset, so sweeping both makes the coverage total: the other five are
    /// held by `function_tool_providers_are_never_on_the_toolset_path`, which
    /// asserts they declare neither the toolset nor `toolset_ga`. Copilot
    /// needs its own sweep rather than inheriting Anthropic's through
    /// `copilot_rows_agree_with_the_same_models_on_the_claude_api`: that test
    /// compares `computer_use` and `toolset_ga` only for rows it can pair with
    /// a Claude API row, and its `unpaired` list exists precisely for
    /// Copilot-only models -- today `claude-haiku-5.5`, which is on the
    /// toolset. Every model Copilot ships ahead of the Claude API catalog
    /// lands there, so without this sweep it would be unguarded by
    /// construction.
    #[test]
    fn catalog_toolset_ga_agrees_with_the_declared_tool_version() {
        let mut on_toolset = 0usize;
        let mut ga_on_an_earlier_version = 0usize;

        for provider in [Provider::Anthropic, Provider::Copilot] {
            for def in provider.model_definitions() {
                if def.uses_computer_toolset() {
                    on_toolset += 1;
                    assert!(
                        def.toolset_ga,
                        "{} ({}) on {:?} is sent computer_toolset_20260801 but is \
                         not recorded as toolset-GA; Anthropic answers 400 to a \
                         toolset request from a model that does not support it",
                        def.name, def.id, provider
                    );
                } else if def.toolset_ga {
                    ga_on_an_earlier_version += 1;
                }
            }
        }

        // Neither counter may be zero, or the sweep above proves nothing: an
        // empty toolset arm passes vacuously, and the lineup is exactly what
        // this weekly check moves.
        assert!(
            on_toolset >= 1,
            "no Anthropic or Copilot row declares computer_toolset_20260801, so the \
             arm above never ran and this sweep proves nothing; the current lineup \
             is toolset-only, so zero here means the catalog lost those rows \
             entirely"
        );
        // And the asymmetry is deliberate, not an oversight. If this reaches
        // zero, someone has put every GA model on the toolset and doubled the
        // input-token overhead on rows that do not need it.
        assert!(
            ga_on_an_earlier_version >= 1,
            "no row is toolset-GA while still being sent an earlier tool version, so \
             the one-directional claim is untested; if that is genuinely true now, \
             say so in the `toolset_ga` field docs AND in the model policy section \
             of the root CLAUDE.md, which states the same asymmetry"
        );
    }

    /// `availability` does not follow from `toolset_ga`: two toolset-GA models
    /// sit on opposite sides of the lifecycle line. This direction has live
    /// instances in both cells and is proven outright.
    #[test]
    fn lifecycle_is_not_inferred_from_toolset_ga() {
        let opus_4_8 = anthropic_model(model_ids::CLAUDE_OPUS_4_8);
        assert!(opus_4_8.toolset_ga);
        assert_eq!(opus_4_8.availability, Availability::Legacy);

        let haiku_5_5 = anthropic_model(model_ids::CLAUDE_HAIKU_5_5);
        assert!(haiku_5_5.toolset_ga);
        assert_eq!(haiku_5_5.availability, Availability::Current);
    }

    /// The converse, and it is deliberately named for the half that has
    /// instances. Two *legacy* models disagree on `toolset_ga`, so the flag
    /// cannot be derived from a legacy label. Among *current* models the
    /// catalog holds no counter-example today — see
    /// `every_current_model_is_toolset_ga_today`, which records that gap as
    /// a measurement rather than leaving this test's name to imply it.
    #[test]
    fn toolset_ga_is_not_inferred_from_a_legacy_lifecycle() {
        let opus_4_8 = anthropic_model(model_ids::CLAUDE_OPUS_4_8);
        assert_eq!(opus_4_8.availability, Availability::Legacy);
        assert!(opus_4_8.toolset_ga);

        let haiku_4_5 = anthropic_model(model_ids::CLAUDE_HAIKU_4_5);
        assert_eq!(haiku_4_5.availability, Availability::Legacy);
        assert!(!haiku_4_5.toolset_ga);
    }

    /// The empty cell of that 2x2, asserted so it cannot rot into a comment.
    ///
    /// As of 2026-12-22 every current Anthropic model is toolset-GA — Haiku
    /// 4.5 was the last current row that was not, and it went legacy when
    /// Haiku 5.5 launched; Opus 5.6 and Sonnet 5.6 arrived GA. Nothing in
    /// the types forbids the combination, so
    /// this is a census, not a rule: when it fails, Anthropic has shipped a
    /// current model that declines the toolset. That is the live instance
    /// `toolset_ga_is_not_inferred_from_a_legacy_lifecycle` is missing, so
    /// add it there, widen this test's name, and fix the paragraph in
    /// `CLAUDE.md` that still says the gap exists. Do not "fix" it by
    /// deriving either field from the other.
    #[test]
    fn every_current_model_is_toolset_ga_today() {
        let current_without_toolset: Vec<_> = Provider::Anthropic
            .model_definitions()
            .iter()
            .filter(|def| def.availability == Availability::Current && !def.toolset_ga)
            .map(|def| def.id)
            .collect();
        assert!(
            current_without_toolset.is_empty(),
            "{current_without_toolset:?} are current but not toolset-GA. The \
             current-and-not-GA cell has an instance again: give it a real \
             assertion instead of this census."
        );
    }

    /// Image tier and tool version are separate axes. Opus 4.6 shares Opus
    /// 4.7's tool version but not its image tier, which is exactly the pairing
    /// the old single list got wrong.
    #[test]
    fn image_tier_is_not_inferred_from_the_tool_version() {
        use crate::constants::ui::standard_resolutions::supports_high_res;

        assert_eq!(
            Provider::Anthropic.computer_use(model_ids::CLAUDE_OPUS_4_7),
            Provider::Anthropic.computer_use(model_ids::CLAUDE_OPUS_4_6),
            "these two models take the same computer-use tool version"
        );
        assert!(supports_high_res(model_ids::CLAUDE_OPUS_4_7));
        assert!(!supports_high_res(model_ids::CLAUDE_OPUS_4_6));
        assert!(!supports_high_res(model_ids::CLAUDE_OPUS_4_5));
        assert!(!supports_high_res(model_ids::CLAUDE_SONNET_4_6));
    }

    /// Exactly one model per provider is recommended, because `default_model`
    /// picks the first recommended one.
    #[test]
    fn each_provider_recommends_exactly_one_model() {
        for provider in [
            Provider::Anthropic,
            Provider::OpenAI,
            Provider::Rig,
            Provider::Gemini,
            Provider::ClaudeCli,
            Provider::CodexCli,
            Provider::Copilot,
        ] {
            let recommended: Vec<_> = provider
                .model_definitions()
                .iter()
                .filter(|def| def.is_recommended)
                .collect();
            assert_eq!(
                recommended.len(),
                1,
                "{} should recommend exactly one model",
                provider.id()
            );
            // And the default must be one Juno shows without advanced settings.
            assert_eq!(recommended[0].availability, Availability::Current);
            assert_eq!(provider.default_model(), recommended[0].id);
        }
    }

    /// A capable model gets its own declared version's tool set and beta flag,
    /// not a hardcoded default.
    #[test]
    fn capable_model_yields_its_declared_version() {
        // Haiku 4.5 is a computer-use model; it just takes the earlier version.
        let haiku = model_ids::CLAUDE_HAIKU_4_5;
        assert!(Provider::Anthropic.model_supports_computer_use(haiku));
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(haiku),
            Some("computer-use-2025-01-24")
        );
        assert_eq!(
            Provider::Anthropic.resolve_tool_type("computer", "computer_20250124", haiku),
            "computer_20250124"
        );

        // A model on the newer tool version must not inherit the old
        // hardcoded default. (Fable 5.1 is legacy since 2026-11-16 and was
        // never Juno's default — Opus 5.5 is — but it is still the clearest
        // `computer_20251124` case, since it is toolset-GA and declines the
        // toolset anyway.)
        let fable = model_ids::CLAUDE_FABLE_5_1;
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(fable),
            Some("computer-use-2025-11-24")
        );
        assert_eq!(
            Provider::Anthropic.resolve_tool_type("computer", "computer_20250124", fable),
            "computer_20251124"
        );
    }

    /// A model Juno cannot drive the computer with carries no computer-use tool
    /// version and no beta flag. Settings keep whatever model string was saved,
    /// so a model retired out of the catalog still reaches this path.
    #[test]
    fn chat_only_model_yields_no_tools_and_no_beta_flag() {
        let retired = "claude-opus-4-1-20250805";

        assert!(!Provider::Anthropic.knows_model(retired));
        assert!(!Provider::Anthropic.model_supports_computer_use(retired));
        assert_eq!(Provider::Anthropic.computer_use_beta_flag(retired), None);
        assert_eq!(
            Provider::Anthropic
                .computer_use(retired)
                .anthropic_version(),
            None
        );
        assert_eq!(
            Provider::Anthropic.get_model_category(retired),
            ModelCategory::GeneralChat
        );
    }

    /// The refusal names the model and says what to do about it.
    #[test]
    fn refusal_names_the_model_and_the_fix() {
        let refusal = Provider::Anthropic
            .computer_use_refusal("claude-opus-4-1-20250805")
            .expect("a model outside the catalog must be refused");
        assert!(refusal.contains("claude-opus-4-1-20250805"));
        assert!(refusal.contains("Settings > AI Provider"));

        // A capable model is never refused.
        assert!(Provider::Anthropic
            .computer_use_refusal(model_ids::CLAUDE_HAIKU_4_5)
            .is_none());
    }

    /// Everything derived from the declaration must agree with it, including
    /// the shape that gets serialized to the frontend.
    #[test]
    fn derived_helpers_agree_with_the_declaration() {
        for provider in [
            Provider::Anthropic,
            Provider::OpenAI,
            Provider::Rig,
            Provider::Gemini,
            Provider::ClaudeCli,
            Provider::CodexCli,
            Provider::Copilot,
        ] {
            for def in provider.model_definitions() {
                let capable = def.computer_use.is_supported();

                assert_eq!(def.supports_computer_use(), capable, "{}", def.name);
                assert_eq!(
                    provider.model_supports_computer_use(def.id),
                    capable,
                    "{}",
                    def.name
                );
                assert_eq!(
                    def.category() == ModelCategory::ComputerUse,
                    capable,
                    "{}",
                    def.name
                );
                assert_eq!(
                    provider.computer_use_refusal(def.id).is_none(),
                    capable,
                    "{}",
                    def.name
                );

                let info = ModelInfo::from(def);
                assert_eq!(info.supports_computer_use, capable, "{}", def.name);
                assert_eq!(info.category, def.category(), "{}", def.name);
            }
        }
    }

    /// The Claude CLI aliases resolve to whatever Anthropic ships as latest, so
    /// a release moves what a row describes with no model ID to grep for. That
    /// is how `haiku` sat on the standard tier after Haiku 5.5 shipped on the
    /// high-resolution one, downscaling every screenshot for it to 1568 px.
    ///
    /// All three track the current generation, and the current generation is
    /// entirely high-resolution, so pin that rather than wait to notice again.
    #[test]
    fn the_cli_aliases_track_the_current_generation_image_tier() {
        for alias in ["opus", "sonnet", "haiku"] {
            let def = Provider::ClaudeCli
                .model_definitions()
                .iter()
                .find(|def| def.id == alias)
                .unwrap_or_else(|| panic!("{alias} must be in the Claude CLI catalog"));
            assert_eq!(
                def.image_tier,
                ImageTier::HighResolution,
                "the CLI `{alias}` alias resolves to the latest model in its line, \
                 and every current model is on the high-resolution tier"
            );
        }
    }

    /// The screenshot resolution tier reads the per-model declaration rather
    /// than keeping a second list of model IDs.
    #[test]
    fn high_res_tier_follows_the_declared_image_tier() {
        use crate::constants::ui::standard_resolutions::supports_high_res;

        assert!(supports_high_res(model_ids::CLAUDE_FABLE_5_2));
        assert!(supports_high_res(model_ids::CLAUDE_FABLE_5_1));
        assert!(supports_high_res(model_ids::CLAUDE_OPUS_5));
        // The Haiku line crosses the tier boundary, so both rows are asserted:
        // a screenshot for 5.5 is captured at 2576 px and for 4.5 at 1568 px.
        assert!(supports_high_res(model_ids::CLAUDE_HAIKU_5_5));
        assert!(!supports_high_res(model_ids::CLAUDE_HAIKU_4_5));
        // Claude CLI aliases track the current generation.
        assert!(supports_high_res("opus"));
        assert!(supports_high_res("sonnet"));
        // An unknown model gets the safe, smaller tier.
        assert!(!supports_high_res("claude-opus-4-1-20250805"));
    }

    /// Every provider's default must be a model Juno shows without advanced
    /// settings, and every current Gemini/OpenAI entry must be a real model ID
    /// from those providers' docs.
    #[test]
    fn other_providers_offer_current_models() {
        assert_eq!(
            Provider::Gemini.default_model(),
            model_ids::GEMINI_3_8_FLASH
        );
        assert_eq!(Provider::OpenAI.default_model(), model_ids::OPENAI_SOL_5_6);
        assert_eq!(Provider::Rig.default_model(), model_ids::OPENAI_SOL_5_6);

        // OpenAI's `computer-use-preview` model shut down 2026-07-23 and must
        // not come back. A saved setting naming it still resolves — Juno keeps
        // the string and treats it as an unknown model — but the catalog does
        // not advertise a model that no longer answers.
        for provider in [Provider::OpenAI, Provider::Rig] {
            assert!(
                !provider.knows_model("computer-use-preview"),
                "{} must not list the shut-down OpenAI CUA model",
                provider.id()
            );
            assert!(
                !provider.model_definitions().is_empty(),
                "{} must not be left with an empty catalog",
                provider.id()
            );
        }
    }

    /// LAC-9556: a catalog row or default that names a shut-down Gemini id
    /// fails every call the user makes with it.
    #[test]
    fn gemini_catalog_and_default_name_no_retired_id() {
        for def in Provider::Gemini.model_definitions() {
            assert!(
                !RETIRED_GEMINI_IDS.contains(&def.id),
                "{} is shut down by Google; remove it from the Gemini catalog",
                def.id
            );
        }
        let default = Provider::Gemini.default_model();
        assert!(
            !RETIRED_GEMINI_IDS.contains(&default),
            "{default} is retired"
        );
        assert!(Provider::Gemini
            .model_definitions()
            .iter()
            .any(|d| d.id == default));
    }

    /// Haiku 4.5 drives the computer through the oldest tool version Juno
    /// sends. Marking it chat-only would remove working function. An old tool
    /// version is still not the same thing as a legacy model — Fable 5.1 is
    /// legacy on `computer_20251124` while Opus 4.8 is legacy and toolset-GA —
    /// it is only that this one happens to be both.
    #[test]
    fn older_tool_version_models_are_not_chat_only() {
        let id = model_ids::CLAUDE_HAIKU_4_5;
        assert!(
            Provider::Anthropic.model_supports_computer_use(id),
            "{id} supports computer use via computer_20250124"
        );
        assert_eq!(
            Provider::Anthropic.computer_use_beta_flag(id),
            Some("computer-use-2025-01-24")
        );
    }
}

#[cfg(test)]
mod port_retired_model_tests {
    use super::*;

    fn ported(provider: Provider, saved: &str) -> Option<(&'static str, &'static str)> {
        provider
            .port_retired_model(saved)
            .map(|def| (def.id, def.name))
    }

    #[test]
    fn a_retired_sonnet_moves_to_the_current_sonnet() {
        // The id LAC-6399 is about: gone from the catalog, still saved.
        let (id, _) = ported(Provider::Anthropic, "claude-sonnet-4-5-20250929")
            .expect("a retired Sonnet must be ported");
        let def = Provider::Anthropic
            .model_definitions()
            .iter()
            .find(|d| d.id == id)
            .expect("target is in the catalog");
        assert_eq!(def.availability, Availability::Current);
        assert_eq!(model_line(id), Some("claude-sonnet"));
    }

    #[test]
    fn the_mechanism_covers_every_line_not_just_sonnet() {
        // None of these ids is in the catalog; each must land on its own line.
        for (retired, line) in [
            ("claude-opus-4-1-20250805", "claude-opus"),
            ("claude-haiku-3-5-20241022", "claude-haiku"),
            ("claude-fable-4", "claude-fable"),
        ] {
            let (id, _) = ported(Provider::Anthropic, retired)
                .unwrap_or_else(|| panic!("{retired} must be ported"));
            assert_eq!(model_line(id), Some(line), "{retired} -> {id}");
        }
    }

    #[test]
    fn copilot_dotted_ids_port_within_the_copilot_catalog() {
        let (id, _) = ported(Provider::Copilot, "claude-sonnet-4.5")
            .expect("a retired Copilot Sonnet must be ported");
        assert!(Provider::Copilot.knows_model(id));
    }

    #[test]
    fn a_choice_the_catalog_knows_is_left_alone() {
        for def in Provider::Anthropic.model_definitions() {
            assert!(
                Provider::Anthropic.port_retired_model(def.id).is_none(),
                "{} is in the catalog and must not be ported",
                def.id
            );
        }
    }

    #[test]
    fn a_newer_unlisted_id_is_never_walked_back() {
        assert!(Provider::Anthropic
            .port_retired_model("claude-opus-9")
            .is_none());
    }

    #[test]
    fn lines_without_a_current_model_and_other_providers_are_left_alone() {
        assert!(Provider::Anthropic
            .port_retired_model("claude-mythos-5")
            .is_none());
        assert!(Provider::Anthropic
            .port_retired_model("my-custom-model")
            .is_none());
        assert!(Provider::OpenAI
            .port_retired_model("claude-sonnet-4-5-20250929")
            .is_none());
    }

    /// `claude-3-5-sonnet-...` puts the version before the family name, so
    /// `model_line` cannot read a line from it. Pinned so a parser change that
    /// starts guessing one (and so rewrites a model the person chose) fails
    /// here (LAC-9719).
    #[test]
    fn a_pre_4_naming_scheme_id_has_no_line_and_is_left_alone() {
        assert!(Provider::Anthropic
            .port_retired_model("claude-3-5-sonnet-20241022")
            .is_none());
    }

    #[test]
    fn each_line_has_exactly_one_current_model() {
        // "The latest of the line" is only well defined if this holds. When a
        // new version ships, the old row must go Legacy in the same change.
        for provider in [Provider::Anthropic, Provider::Copilot] {
            let mut lines: Vec<&str> = provider
                .model_definitions()
                .iter()
                .filter(|d| d.availability == Availability::Current)
                .filter_map(|d| model_line(d.id))
                .collect();
            let total = lines.len();
            lines.sort_unstable();
            lines.dedup();
            assert_eq!(
                lines.len(),
                total,
                "{provider:?}: two Current models in one line"
            );
        }
    }

    #[test]
    fn a_bare_major_is_older_than_its_point_release() {
        // `claude-sonnet-5` must port to `claude-sonnet-5.5`: relies on
        // `[5] < [5, 5]`, the ordering of Vec<u32>.
        assert!(model_version("claude-sonnet-5") < model_version("claude-sonnet-5.5"));
        assert!(model_version("claude-sonnet-4-5-20250929") < model_version("claude-sonnet-5"));
        assert_eq!(model_version("claude-opus-4-5-20251101"), vec![4, 5]);
    }

    #[test]
    fn display_name_reads_like_a_model_name() {
        assert_eq!(
            display_name_from_id("claude-sonnet-4-5-20250929"),
            "Claude Sonnet 4.5"
        );
        assert_eq!(display_name_from_id("claude-opus-5.5"), "Claude Opus 5.5");
        assert_eq!(display_name_from_id("not-a-claude-id"), "not-a-claude-id");
        assert_eq!(display_name_from_id("claude-opus-4-5"), "Claude Opus 4.5");
        assert_eq!(display_name_from_id("claude-haiku-4.5"), "Claude Haiku 4.5");
        // No parsable version: no trailing space.
        let name = display_name_from_id("claude-opus-20250101");
        assert_eq!(name, name.trim());
    }
}
