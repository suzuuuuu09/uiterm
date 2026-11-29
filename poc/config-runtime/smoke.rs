mod host;

use host::{ConfigEvalParams, eval_config_poc};
use std::path::PathBuf;

#[tokio::test]
async fn config_runtime_eval_ts_actions_and_hooks() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let sample = manifest_dir
        .parent()
        .unwrap()
        .join("poc/config-runtime/sample.config.ts");

    let res = eval_config_poc(ConfigEvalParams {
        config_path: sample.to_string_lossy().to_string(),
        action_name: Some("greet".into()),
        action_args: Some(serde_json::json!({ "name": "uiterm" })),
        event_name: Some("onAgentStatus".into()),
        event_payload: Some(serde_json::json!({
            "terminal": "t1",
            "status": "blocked",
            "turn": 3
        })),
    })
    .await
    .expect("eval_config_poc");

    assert_eq!(res.config["theme"], "uiterm-dark");
    assert_eq!(res.action_result["message"], "こんにちは、uitermさん");
    assert_eq!(res.hook_result["notified"], true);
    assert!(res.startup_ms > 0.0);
    assert!(res.rpc_ms > 0.0);
    assert!(res.worker_rss_bytes.unwrap_or(0) > 0);
}
