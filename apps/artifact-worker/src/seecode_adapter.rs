//! SeeCode Generator Adapter（WP-AS-06；上游实现：ai-pm `viz_seecode_adapter`
//! 去 pm-* 依赖移植，ART-03 §2 资产拆分表执行）。
//!
//! - 只以子进程方式调用 `node tools/seecode/scripts/seecode.mjs`
//! - 只产出 **SVG**（HTML 中间产物不对外投递）
//! - 全程经 [`crate::render_sandbox`]（零凭据 / 输入不进命令行 / 超时 / 输出上限）
//! - 产物由执行循环在提交边界经 [`crate::svg_safety::inspect_svg`] 静态化把闸
//!   （闸在执行器边界而非适配器内部：任何 `GeneratorAdapter` 实现都无法绕过）
//!
//! ## 两步渲染
//!
//! SeeCode CLI 的形态是 `render`（spec → HTML）再 `export`（HTML → SVG）。
//! 两步必须在**同一个沙箱工作目录**内完成（中间 HTML 要传递），
//! 因此本适配器自管临时目录并复用给两次沙箱调用。
//!
//! ## 输入契约（A3A-22 / ART-02 开放项 #21）
//!
//! Adapter 接收 Artifact Service 的公开输入 envelope；本模块将 `diagram`
//! 编译为 SeeCode CLI 根级 spec，并把 envelope options 映射到 common schema。
//! 类型清单必须匹配 vendored `types.mjs` 的 TYPES + ALIASES（不是 schemas 文件名）；
//! CLI 的逐字段 JSON Schema 校验仍是执行前的第二道校验。

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::render_sandbox::{SandboxConfig, SandboxError, run_sandboxed};

/// 注册表/能力表两侧共享的 Adapter 版本契约常量（migrations 0006 钉住
/// `generator_registry.adapter_version`；claim v2 以此等值匹配）。
pub const SEECODE_ADAPTER_VERSION: &str = "svg-as-1";

/// generator_id（注册表 seed）。
pub const SEECODE_GENERATOR_ID: &str = "seecode";

/// diagram.type 合法清单（与 vendored types.mjs 的 TYPES + ALIASES 对齐，单测锁定）。
pub const DIAGRAM_TYPES: &[&str] = &[
    "architecture",
    "architecture-delta",
    "bar",
    "beeswarm",
    "bubble",
    "bump",
    "data-flow",
    "db-schema",
    "deployment",
    "dependency",
    "dp-integration",
    "dp-security-matrix",
    "dumbbell",
    "er",
    "exploded",
    "fishbone",
    "flowchart",
    "funnel",
    "gantt",
    "heatmap",
    "high-level",
    "high-level-vertical",
    "isometric",
    "isometric-plan",
    "it-state",
    "journey",
    "kanban",
    "layers",
    "line",
    "loop",
    "loop-terminal",
    "marimekko",
    "medallion",
    "nested",
    "org-chart",
    "polar",
    "process",
    "pyramid",
    "quadrant",
    "quadrant-consultant",
    "radar",
    "ridgeline",
    "sankey",
    "scatter",
    "sequence",
    "sequence-oauth",
    "slopegraph",
    "state",
    "state-lifecycle",
    "story-map",
    "streamgraph",
    "swimlane",
    "timeline",
    "tree",
    "tree-block-decomposition",
    "treemap",
    "uml-class",
    "venn",
    "wardley",
    "waterfall",
];

/// Adapter 执行错误（调用方映射为受控 fail 语义）。
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// 输入被拒绝（确定性错误：不重试）。
    #[error("input rejected: {0}")]
    Rejected(String),
    /// 执行失败（确定性：CLI/渲染层报错，不重试）。
    #[error("render failed: {0}")]
    Failed(String),
    /// 暂时性失败（超时/资源：可重试）。
    #[error("render unavailable: {0}")]
    Unavailable(String),
    /// 产物未通过静态化检查（确定性：不重试）。
    #[error("svg safety check failed: {0}")]
    UnsafeOutput(String),
}

/// Generator Adapter 抽象（执行循环只面向本 trait，便于测试注入假渲染器）。
#[async_trait::async_trait]
pub trait GeneratorAdapter: Send + Sync {
    fn generator_id(&self) -> &'static str;
    fn adapter_version(&self) -> &'static str;
    /// 渲染并静态化检查；成功返回 SVG 字节（已通过 inspect_svg）。
    async fn render(&self, input: &serde_json::Value) -> Result<Vec<u8>, AdapterError>;
}

/// SeeCode Adapter。
pub struct SeeCodeAdapter {
    /// `tools/seecode/scripts/seecode.mjs` 的路径。
    cli: PathBuf,
    /// 单次子进程执行超时。
    timeout: Duration,
    /// stdout 上限。
    max_output_bytes: usize,
}

impl SeeCodeAdapter {
    /// 以 CLI 路径构造（建议绝对路径）。
    ///
    /// 相对路径在构造时立即基于**当前进程 CWD** 解析为绝对路径：渲染沙箱
    /// 把子进程 `current_dir` 指到即焚 workdir，相对路径在那里解析不到
    /// （node exit 1 → RENDER_FAILED；192.168.2.145 部署实测暴露）。解析
    /// 失败（路径不存在）保留原值，让错误在沙箱 stderr 里可见。
    pub fn new(cli: impl Into<PathBuf>) -> Self {
        let path: PathBuf = cli.into();
        let cli = std::fs::canonicalize(&path).unwrap_or(path);
        Self {
            cli,
            timeout: Duration::from_secs(60),
            max_output_bytes: 8 * 1024 * 1024,
        }
    }

    fn base_config(&self, args: Vec<String>, workdir: PathBuf) -> SandboxConfig {
        SandboxConfig {
            program: "node".to_string(),
            args,
            timeout: self.timeout,
            max_output_bytes: self.max_output_bytes,
            extra_env: vec![(
                "SEECODE_FONT_CACHE".to_string(),
                font_cache_dir().to_string_lossy().into_owned(),
            )],
            workdir: Some(workdir),
            payload_file: None,
        }
    }

    /// 跑一步 CLI，返回 stdout（JSON 单行）。
    async fn run_cli(
        &self,
        args: Vec<String>,
        workdir: &Path,
        payload_file: Option<(&str, &[u8])>,
    ) -> Result<Vec<u8>, SandboxError> {
        let mut config = self.base_config(args, workdir.to_path_buf());
        let payload: Vec<u8> = match payload_file {
            Some((filename, bytes)) => {
                config.payload_file = Some(filename.to_string());
                bytes.to_vec()
            }
            None => Vec::new(),
        };
        run_sandboxed(&config, &payload).await
    }
}

/// SeeCode CLI 的字体字节缓存目录（宿主视角的稳定路径）。
///
/// Google Fonts 对同一 css2 URL 每次请求返回字节不同的子集，会把「同输入
/// 必须同输出」的渲染契约打破（回归基线的前提）。CLI 端按 URL 缓存字体
/// 字节；而沙箱把子进程的 TMPDIR/TMP/TEMP/HOME 全部映射进每次渲染即焚的
/// workdir，所以必须用 extra_env 把缓存目录显式钉在宿主临时目录上。
fn font_cache_dir() -> PathBuf {
    std::env::temp_dir().join("seecode-font-cache")
}

/// 从 CLI 的 JSON 单行输出里取 `out` 字段（相对/绝对路径都接受）。
fn parse_out_path(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let line = text.lines().find(|l| l.trim_start().starts_with('{'))?;
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        return None;
    }
    value
        .get("out")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn map_sandbox_error(error: SandboxError) -> AdapterError {
    match error {
        SandboxError::Timeout(duration) => {
            AdapterError::Unavailable(format!("render timeout after {}s", duration.as_secs()))
        }
        SandboxError::OutputTooLarge { limit } => {
            AdapterError::Failed(format!("render output exceeded {limit} bytes"))
        }
        SandboxError::NonZeroExit { code, stderr } => {
            AdapterError::Failed(format!("renderer exited {code}: {stderr}"))
        }
        SandboxError::Internal(message) => AdapterError::Unavailable(message),
    }
}

/// 将 Artifact Service 的公开输入 envelope 编译为 SeeCode CLI spec。
///
/// API 持久化的是 {schema, schema_version, diagram, options, provenance}；
/// SeeCode CLI 只接受根级 {type, title, nodes, edges, ...}。只把 diagram
/// 作为 spec 主体，并把公开 options 映射到 SeeCode common schema；provenance
/// 仅用于追溯，绝不进入渲染器。
fn compile_input_envelope(input: &serde_json::Value) -> Result<serde_json::Value, AdapterError> {
    let root = input
        .as_object()
        .ok_or_else(|| AdapterError::Rejected("input envelope must be an object".into()))?;

    const ALLOWED_FIELDS: &[&str] = &[
        "schema",
        "schema_version",
        "diagram",
        "options",
        "provenance",
    ];
    if root
        .keys()
        .any(|key| !ALLOWED_FIELDS.contains(&key.as_str()))
    {
        return Err(AdapterError::Rejected(
            "input envelope contains an unsupported field".into(),
        ));
    }
    if root.get("schema").and_then(serde_json::Value::as_str) != Some("smark.seecode.input") {
        return Err(AdapterError::Rejected(
            "input schema must be smark.seecode.input".into(),
        ));
    }
    if root
        .get("schema_version")
        .and_then(serde_json::Value::as_str)
        != Some("1")
    {
        return Err(AdapterError::Rejected(
            "unsupported input schema version".into(),
        ));
    }

    let diagram = root
        .get("diagram")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| AdapterError::Rejected("input.diagram must be an object".into()))?;
    let diagram_type = diagram
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if !DIAGRAM_TYPES.contains(&diagram_type) {
        return Err(AdapterError::Rejected(
            "diagram.type is not a supported SeeCode type".into(),
        ));
    }

    if let Some(provenance) = root.get("provenance") {
        let provenance = provenance
            .as_object()
            .ok_or_else(|| AdapterError::Rejected("input.provenance must be an object".into()))?;
        for (key, value) in provenance {
            if !matches!(
                key.as_str(),
                "source_system" | "source_schema" | "correlation_id"
            ) {
                return Err(AdapterError::Rejected(
                    "input.provenance contains an unsupported field".into(),
                ));
            }
            match value.as_str() {
                Some(text) if !text.trim().is_empty() && text.chars().count() <= 128 => {}
                _ => {
                    return Err(AdapterError::Rejected(format!(
                        "input.provenance.{key} must be a non-empty string of at most 128 characters"
                    )));
                }
            }
        }
    }

    let mut spec = diagram.clone();
    // Worker rendering must be offline-safe. SeeCode defaults to Google Fonts,
    // whose export path performs outbound fetches and sends diagram characters
    // in the font subset query. Until runtime egress isolation is approved,
    // force system fonts even when callers omit options.
    spec.insert("fonts".into(), serde_json::Value::String("system".into()));
    if let Some(options) = root.get("options") {
        let options = options
            .as_object()
            .ok_or_else(|| AdapterError::Rejected("input.options must be an object".into()))?;
        for (key, value) in options {
            match key.as_str() {
                "theme" => {
                    let theme = value.as_str().ok_or_else(|| {
                        AdapterError::Rejected("input.options.theme must be a string".into())
                    })?;
                    if !matches!(theme, "light" | "dark" | "terminal") {
                        return Err(AdapterError::Rejected(
                            "input.options.theme must be light, dark, or terminal".into(),
                        ));
                    }
                    // 顶层 options 是 envelope 级渲染策略，优先于 diagram 内的 common field。
                    spec.insert("skin".into(), serde_json::Value::String(theme.into()));
                }
                "font_mode" => {
                    let font_mode = value.as_str().ok_or_else(|| {
                        AdapterError::Rejected("input.options.font_mode must be a string".into())
                    })?;
                    if font_mode != "system" {
                        return Err(AdapterError::Rejected(
                            "input.options.font_mode must be system until Worker egress isolation is enabled".into(),
                        ));
                    }
                    spec.insert("fonts".into(), serde_json::Value::String("system".into()));
                }
                _ => {
                    return Err(AdapterError::Rejected(
                        "input.options contains an unsupported field".into(),
                    ));
                }
            }
        }
    }

    Ok(serde_json::Value::Object(spec))
}

#[async_trait::async_trait]
impl GeneratorAdapter for SeeCodeAdapter {
    fn generator_id(&self) -> &'static str {
        SEECODE_GENERATOR_ID
    }

    fn adapter_version(&self) -> &'static str {
        SEECODE_ADAPTER_VERSION
    }

    async fn render(&self, input: &serde_json::Value) -> Result<Vec<u8>, AdapterError> {
        // 将持久化 envelope 编译为 CLI 根级 spec；schema/provenance 不传给渲染器。
        let spec = compile_input_envelope(input)?;

        let workdir = std::env::temp_dir()
            .join("artifact-worker-seecode")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&workdir).map_err(|e| {
            AdapterError::Unavailable(format!("create workdir {} failed: {e}", workdir.display()))
        })?;

        // 结果在 return 前读走；workdir 由本函数负责清理
        let result = self.render_two_steps(&workdir, &spec).await;
        let _ = std::fs::remove_dir_all(&workdir);
        result
    }
}

impl SeeCodeAdapter {
    /// 实际的两步渲染：render（spec.json → HTML）→ export（HTML → SVG）。
    async fn render_two_steps(
        &self,
        workdir: &Path,
        input: &serde_json::Value,
    ) -> Result<Vec<u8>, AdapterError> {
        let cli = self.cli.to_string_lossy().to_string();
        let spec_json = serde_json::to_vec(input)
            .map_err(|e| AdapterError::Failed(format!("serialize spec failed: {e}")))?;

        // ① render：spec.json → diagram.html（spec 经文件传入，不进命令行）
        let render_stdout = self
            .run_cli(
                vec![cli.clone(), "render".to_string(), "spec.json".to_string()],
                workdir,
                Some(("spec.json", &spec_json)),
            )
            .await
            .map_err(map_sandbox_error)?;

        let html_path = parse_out_path(&render_stdout).ok_or_else(|| {
            AdapterError::Failed(format!(
                "render returned no out path: {}",
                String::from_utf8_lossy(&render_stdout)
            ))
        })?;
        let html_name = Path::new(&html_path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or_else(|| {
                AdapterError::Failed("render returned a path with no file name".into())
            })?;

        // ② export：diagram.html → diagram.svg（纯 Node，无需浏览器）
        let _ = self
            .run_cli(
                vec![
                    cli,
                    "export".to_string(),
                    html_name,
                    "--formats".to_string(),
                    "svg".to_string(),
                ],
                workdir,
                None,
            )
            .await
            .map_err(map_sandbox_error)?;

        // ③ 读回 SVG（export 产物与 HTML 同名同目录）
        let svg_path = workdir.join(
            Path::new(&html_path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "diagram".to_string())
                + ".svg",
        );
        std::fs::read(&svg_path)
            .map_err(|e| AdapterError::Failed(format!("read {} failed: {e}", svg_path.display())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_path_is_parsed_from_cli_json_line() {
        let stdout = br#"{"ok":true,"out":"C:\\tmp\\x\\attack.html","type":"architecture"}"#;
        assert_eq!(
            parse_out_path(stdout).as_deref(),
            Some("C:\\tmp\\x\\attack.html")
        );
    }

    #[test]
    fn failed_cli_output_yields_none() {
        let stdout = br#"{"ok":false,"problems":[{"code":"E_SPEC","at":"nodes[0]"}]}"#;
        assert_eq!(parse_out_path(stdout), None);
    }

    #[test]
    fn input_envelope_compiles_to_root_level_seecode_spec() {
        let input = serde_json::json!({
            "schema": "smark.seecode.input",
            "schema_version": "1",
            "diagram": {
                "type": "architecture",
                "title": "Envelope compilation",
                "nodes": [{"id": "api", "label": "API"}],
                "edges": []
            },
            "options": {"theme": "dark", "font_mode": "system"},
            "provenance": {"source_system": "test", "source_schema": "fixture/1"}
        });

        let spec = compile_input_envelope(&input).expect("valid envelope");
        assert_eq!(spec["type"], "architecture");
        assert_eq!(spec["title"], "Envelope compilation");
        assert_eq!(spec["skin"], "dark");
        assert_eq!(spec["fonts"], "system");
        assert!(spec.get("schema").is_none());
        assert!(spec.get("schema_version").is_none());
        assert!(spec.get("diagram").is_none());
        assert!(spec.get("options").is_none());
        assert!(spec.get("provenance").is_none());
    }

    #[test]
    fn unsupported_envelope_options_are_rejected() {
        let input = serde_json::json!({
            "schema": "smark.seecode.input",
            "schema_version": "1",
            "diagram": {"type": "architecture", "nodes": []},
            "options": {"arbitrary_cli_flag": true}
        });
        assert!(matches!(
            compile_input_envelope(&input),
            Err(AdapterError::Rejected(_))
        ));
    }

    #[test]
    fn google_fonts_mode_is_rejected_until_worker_egress_is_isolated() {
        let input = serde_json::json!({
            "schema": "smark.seecode.input",
            "schema_version": "1",
            "diagram": {"type": "architecture", "nodes": []},
            "options": {"font_mode": "google"}
        });
        assert!(matches!(
            compile_input_envelope(&input),
            Err(AdapterError::Rejected(_))
        ));
    }

    #[test]
    fn omitted_font_mode_defaults_to_system_fonts() {
        let input = serde_json::json!({
            "schema": "smark.seecode.input",
            "schema_version": "1",
            "diagram": {"type": "architecture", "nodes": []}
        });
        let spec = compile_input_envelope(&input).expect("valid envelope");
        assert_eq!(spec["fonts"], "system");
    }

    #[test]
    fn unsupported_diagram_type_is_rejected() {
        let adapter = SeeCodeAdapter::new("tools/seecode/scripts/seecode.mjs");
        let input = serde_json::json!({
            "schema": "smark.seecode.input",
            "schema_version": "1",
            "diagram": {"type": "vizspec-unknown", "title": "x"}
        });
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(adapter.render(&input));
        assert!(matches!(result, Err(AdapterError::Rejected(_))));
    }

    #[test]
    fn diagram_type_list_matches_vendored_cli_registry() {
        // CLI type slugs come from TYPES and ALIASES in types.mjs, not schema filenames.
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let registry =
            std::path::Path::new(manifest_dir).join("../../tools/seecode/scripts/lib/types.mjs");
        let source = std::fs::read_to_string(&registry).unwrap_or_else(|e| {
            panic!(
                "vendored type registry {} must exist: {e}",
                registry.display()
            )
        });
        assert_eq!(DIAGRAM_TYPES.len(), 60, "TYPES + ALIASES count changed");
        for slug in DIAGRAM_TYPES {
            let present = source.contains(&format!("{slug}:"))
                || source.contains(&format!("'{slug}':"))
                || source.contains(&format!("\"{slug}\":"));
            assert!(
                present,
                "DIAGRAM_TYPES entry '{slug}' is absent from types.mjs"
            );
        }
        assert!(!DIAGRAM_TYPES.contains(&"common"));
        assert!(!DIAGRAM_TYPES.contains(&"graph"));
    }

    #[test]
    fn adapter_identity_is_stable() {
        let adapter = SeeCodeAdapter::new("x");
        assert_eq!(adapter.generator_id(), "seecode");
        assert_eq!(adapter.adapter_version(), SEECODE_ADAPTER_VERSION);
    }
}
