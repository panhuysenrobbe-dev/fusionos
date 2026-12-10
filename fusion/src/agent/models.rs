//! Final AI model roles, routing rules, and Live residency configuration.
//!
//! This module is metadata only. It does not download weights, perform
//! inference, capture media, or add networking. The deterministic rule-based
//! intent parser remains a testable command codec, not a fourth AI model.

/// The complete set of AI responsibilities in fusionOS.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelRole {
    MainBrain,
    LocalAssistant,
    Live,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelLocation {
    Cloud,
    OnDevice,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Residency {
    /// Cloud models have no on-device residency state.
    NotApplicable,
    Always,
    OnDemand,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelDescriptor {
    pub role: ModelRole,
    pub id: &'static str,
    pub name: &'static str,
    pub location: ModelLocation,
    pub residency: Residency,
}

pub const MAIN_BRAIN: ModelDescriptor = ModelDescriptor {
    role: ModelRole::MainBrain,
    id: "deepseek-flash",
    name: "DeepSeek V4.1 Flash 1017",
    location: ModelLocation::Cloud,
    residency: Residency::NotApplicable,
};

pub const LOCAL_ASSISTANT: ModelDescriptor = ModelDescriptor {
    role: ModelRole::LocalAssistant,
    id: "gemma-4-e4b",
    name: "Gemma 4 E4B",
    location: ModelLocation::OnDevice,
    residency: Residency::Always,
};

pub const LIVE_MODEL: ModelDescriptor = ModelDescriptor {
    role: ModelRole::Live,
    id: "minicpm-o-4.5",
    name: "MiniCPM-o 4.5",
    location: ModelLocation::OnDevice,
    residency: Residency::OnDemand,
};

/// Closed registry: exactly these three roles exist in fusionOS.
pub static REGISTRY: [ModelDescriptor; 3] = [MAIN_BRAIN, LOCAL_ASSISTANT, LIVE_MODEL];

pub fn entries() -> &'static [ModelDescriptor] {
    &REGISTRY
}

pub fn descriptor(role: ModelRole) -> &'static ModelDescriptor {
    // Every enum variant has one entry; keeping lookup total avoids a
    // parallel mutable registry or model-selection fallback.
    &REGISTRY[role as usize]
}

/// Request classes used by the declarative routing table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestKind {
    WakeWord,
    QuickOfflineCommand,
    SimpleScreenQuestion,
    MultiStepRequest,
    Planning,
    ReasoningAgentTool,
    ComplexQuestion,
    LiveConversation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoutingRule {
    pub request: RequestKind,
    pub destination: ModelRole,
}

/// Local work stays on Gemma; reasoning and complex escalation go to
/// DeepSeek. MiniCPM-o owns only the full-duplex Live conversation and can
/// escalate difficult questions to DeepSeek without ending that conversation.
pub static ROUTING_RULES: [RoutingRule; 8] = [
    RoutingRule { request: RequestKind::WakeWord, destination: ModelRole::LocalAssistant },
    RoutingRule { request: RequestKind::QuickOfflineCommand, destination: ModelRole::LocalAssistant },
    RoutingRule { request: RequestKind::SimpleScreenQuestion, destination: ModelRole::LocalAssistant },
    RoutingRule { request: RequestKind::MultiStepRequest, destination: ModelRole::MainBrain },
    RoutingRule { request: RequestKind::Planning, destination: ModelRole::MainBrain },
    RoutingRule { request: RequestKind::ReasoningAgentTool, destination: ModelRole::MainBrain },
    RoutingRule { request: RequestKind::ComplexQuestion, destination: ModelRole::MainBrain },
    RoutingRule { request: RequestKind::LiveConversation, destination: ModelRole::Live },
];

pub fn route(request: RequestKind) -> ModelRole {
    let mut index = 0;
    while index < ROUTING_RULES.len() {
        if ROUTING_RULES[index].request == request {
            return ROUTING_RULES[index].destination;
        }
        index += 1;
    }
    // RequestKind is closed and every variant is present above. A complex
    // fallback is safer than accidentally handling unknown work locally.
    ModelRole::MainBrain
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryPolicy {
    pub local_assistant_always_loaded: bool,
    pub live_load_on_open: bool,
    pub live_unload_on_close: bool,
    pub pause_local_assistant_during_live_on_low_ram: bool,
}

pub const LOW_RAM_TARGET: &str = "Snapdragon 845";
pub const MEMORY_POLICY: MemoryPolicy = MemoryPolicy {
    local_assistant_always_loaded: true,
    live_load_on_open: true,
    live_unload_on_close: true,
    pause_local_assistant_during_live_on_low_ram: true,
};

/// Live frame source selection is data only; capture arrives in Phase 5.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveVideoSource {
    Camera,
    Screen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveConfig {
    pub video_source: LiveVideoSource,
    pub screen_frames_per_second: u32,
    pub pause_local_assistant_on_low_ram: bool,
}

pub const LIVE_CONFIG: LiveConfig = LiveConfig {
    video_source: LiveVideoSource::Camera,
    screen_frames_per_second: 1,
    pause_local_assistant_on_low_ram: true,
};
