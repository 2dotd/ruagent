use super::*;

#[test]
fn test_set_agent_info_updates_provider_and_model() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cases = [
        ("standard provider/model format", "root", "openai/gpt-4o", "openai", "gpt-4o", "anthropic", "claude-sonnet-4-0"),
        ("cross-provider fallback updates provider", "root", "anthropic/claude-sonnet-4-0", "anthropic", "claude-sonnet-4-0", "openai", "gpt-4o"),
        ("model name containing slash", "root", "dmr/ai/llama3.2", "dmr", "ai/llama3.2", "openai", "gpt-4o"),
        ("model name with multiple slashes", "root", "provider/namespace/model/version", "provider", "namespace/model/version", "old", "old-model"),
        ("model without slash keeps only model", "root", "gpt-4o", "original", "gpt-4o", "original", "old-model"),
    ];

    for (name, agent_name, model_id, want_provider, want_model, initial_provider, initial_model) in cases {
        let ss = Arc::new(SessionState::new(None));
        let mut m = Sidebar::new(AnimRuntime::new(), ss);
        m.available_agents = vec![AgentDetails {
            name: agent_name.to_string(),
            provider: initial_provider.to_string(),
            model: initial_model.to_string(),
            description: "Test agent".to_string(),
            thinking: String::new(),
        }];

        m.set_agent_info(agent_name, model_id, "Updated description", 0, "", 0);
        assert_eq!(1, m.available_agents.len(), "{name}");
        assert_eq!(want_provider, m.available_agents[0].provider, "{name}");
        assert_eq!(want_model, m.available_agents[0].model, "{name}");
    }
}

#[test]
fn test_set_agent_info_only_updates_matching_agent() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.available_agents = vec![
        agent_details("agent1", "openai", "gpt-4o", ""),
        agent_details("agent2", "anthropic", "claude-sonnet-4-0", ""),
        agent_details("agent3", "google", "gemini-2.0-flash", ""),
    ];

    m.set_agent_info("agent2", "openai/gpt-5", "New description", 0, "", 0);
    assert_eq!("openai", m.available_agents[0].provider);
    assert_eq!("gpt-4o", m.available_agents[0].model);
    assert_eq!("openai", m.available_agents[1].provider);
    assert_eq!("gpt-5", m.available_agents[1].model);
    assert_eq!("google", m.available_agents[2].provider);
    assert_eq!("gemini-2.0-flash", m.available_agents[2].model);
}

#[test]
fn test_set_agent_info_empty_model_id_no_update() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.available_agents = vec![agent_details("root", "openai", "gpt-4o", "")];
    m.set_agent_info("root", "", "description", 0, "", 0);
    assert_eq!("openai", m.available_agents[0].provider);
    assert_eq!("gpt-4o", m.available_agents[0].model);
}

#[test]
fn test_set_agent_info_nonexistent_agent() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.available_agents = vec![agent_details("agent1", "openai", "gpt-4o", "")];
    m.set_agent_info("nonexistent", "anthropic/claude-sonnet-4-0", "description", 0, "", 0);
    assert_eq!("openai", m.available_agents[0].provider);
    assert_eq!("gpt-4o", m.available_agents[0].model);
}

#[test]
fn test_set_agent_info_compaction_attribution() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);

    m.set_agent_info("root", "anthropic/claude", "desc", 16_000, "local/small", 128_000);
    assert_eq!("local/small", m.agent_compaction_model);
    assert_eq!(128_000, m.agent_primary_limit);

    *m.cache_dirty.lock().unwrap() = false;
    m.set_agent_info("root", "anthropic/claude", "desc", 16_000, "local/small", 128_000);
    assert!(!*m.cache_dirty.lock().unwrap());

    m.set_agent_info("root", "anthropic/claude", "desc", 128_000, "", 0);
    assert!(m.agent_compaction_model.is_empty());
    assert_eq!(0, m.agent_primary_limit);
}
