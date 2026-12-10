// Hermes Core 边守卫(UNBIENNIUM P5/D10 fork 自 宿主仓 LUTETIUM_V1 D1 逻辑;ADR-D2-1 同构):编译期依赖边守卫 —— 唯一一份逻辑,被全部成员 crate 的
// build.rs 经 include! 引入(路径按目录深度两种;NEODYMIUM_V1 起 31 成员 = core 家族
// routing/usage 在册,ND-06 臂以「build.rs 计数 == cargo metadata 成员数」自证覆盖面,
// 不再吃硬编码字面)。规则唯一事实源 = tools/boundary/edges.toml。
// 整体为一个块表达式(include! 表达式位只收单表达式,incomplete_include)。
//
// 语义:从 CARGO_MANIFEST_DIR 向上找到 edges.toml ⇒ 严格校验([dependencies] 内 hermes-core-*
// 必须逐条命中 edges 白名单、未登记 crate 即违规、[dev-dependencies] 必须命中 dev_edges 豁免、
// forbid_external 家族禁令);找不到 ⇒ no-op(离开仓库树的打包副本,cargo package 产物)。
// V3-01(注入实验实证)盲区封堵:①`target.'cfg(…)'.dependencies` 段
// 与 `[dependencies]` 同判(此前两道闸同时跳过该段,非法边可静默编译);②段内
// `package = "hermes-core-…"` 改名形态按真实包名校验(键别名绕过前缀识别)。多行内联表与
// 一切非常规书写由第三道闸 tools/boundary/check_metadata.mjs(cargo metadata 真实解析)兜底。
// 豁免登记:commerce dev-deps 两行(platform_kit 自足验收)、gateway dev-deps 十行(测试专边)
// —— 全部逐行登记于 edges.toml dev_edges,带理由。
// 自研豁免(EX):无成熟标准件做有向 workspace 边闸(cargo-deny bans 无有向边;machete/udeps
// 只测未用依赖),本守卫 ~130 行纯 std、零新依赖,复杂度上限登记于内部设计记录。
{
    let boundary_manifest_dir = std::path::Path::new(&manifest_dir);
    // Hermes Core fork(UNBIENNIUM P5/D10): zero sibling-repo semantics - this repo
    // owns its rules; crates resolve the edges.toml upward; packaged copies outside
    // the repo tree keep the no-op semantics.
    let boundary_edges_path = match boundary_manifest_dir.ancestors().find_map(|dir| {
        let candidate = dir.join("tools/boundary/edges.toml");
        if candidate.is_file() { Some(candidate) } else { None }
    }) {
        Some(path) => path,
        None => return,
    };
    println!("cargo:rerun-if-changed={}", boundary_edges_path.display());
    let boundary_manifest_path = std::path::Path::new(&manifest_dir).join("Cargo.toml");
    println!("cargo:rerun-if-changed={}", boundary_manifest_path.display());
    let edges_src = std::fs::read_to_string(&boundary_edges_path).expect("boundary: read edges.toml");
    let manifest_src = std::fs::read_to_string(&boundary_manifest_path).expect("boundary: read Cargo.toml");

    // 行级段解析:仅认整行 `key = [` 与整行 `]`,注释内的方括号/引号不构成边界
    fn boundary_section(src: &str, key: &str) -> Vec<String> {
        let marker = format!("{key} = [");
        let mut out = Vec::new();
        let mut inside = false;
        for line in src.lines() {
            let trimmed = line.trim();
            if !inside {
                if trimmed == marker {
                    inside = true;
                }
                continue;
            }
            if trimmed == "]" {
                break;
            }
            out.extend(
                trimmed
                    .split('"')
                    .enumerate()
                    .filter(|(i, _)| i % 2 == 1)
                    .map(|(_, s)| s.to_string()),
            );
        }
        out
    }

    // V3-01:段分类 —— `dependencies` 与 `target.'…'.dependencies` 返回 Some(false)(普通
    // 依赖);`dev-dependencies` 与 `target.'…'.dev-dependencies` 返回 Some(true)(开发豁免域)。
    // 其余段(build-dependencies、package、features 等)返回 None —— build-dependencies 只作用于
    // build.rs 编译,不能承载 crate 本体的 use 级依赖,不构成边界豁口(审计 §6.3 否证在案)。
    fn boundary_dep_kind(section: &str) -> Option<bool> {
        if section == "dev-dependencies"
            || (section.starts_with("target.") && section.ends_with(".dev-dependencies"))
        {
            return Some(true);
        }
        // ".dependencies" 后缀不会误吞 dev-dependencies:后者以 "-dependencies" 结尾(连字符
        // 非点号),两者字面不相交;顺序仍先判 dev 以自证。
        if section == "dependencies"
            || (section.starts_with("target.") && section.ends_with(".dependencies"))
        {
            return Some(false);
        }
        None
    }

    // V3-01:改名包识别 —— `alias = { package = "hermes-core-x", … }` 的键名不含 hermes-core-
    // 前缀,旧解析按键读即漏;段内任意行出现 package 标记即提取真实包名(单行内联表与
    // 多行表的 `package = "…"` 独立行同覆盖,因为按行扫描不假设键值同行)。
    fn boundary_renamed(line: &str) -> Option<String> {
        let rest = line[line.find("package")?..].trim_start();
        let rest = rest.strip_prefix("package")?.trim_start();
        let rest = rest.strip_prefix('=')?.trim_start();
        let rest = rest.strip_prefix('"')?;
        let end = rest.find('"')?;
        let real = rest[..end].to_string();
        real.strip_prefix("hermes-core-").map(str::to_string)
    }

    // 返回 (内部 hermes-core-* 短名, 外部 crate 键名)。外部名单独成列是 ND-04b 负控
    // (NEODYMIUM_V1)实证的守卫缺陷修复:旧形 forbid_external 家族禁令只对内部列表
    // 判定,外部 crate(axum/reqwest/rusqlite…)从不入列 ⇒ 55 条禁令在编译期闸
    // 结构性 no-op(仅 check_metadata.mjs 第三道闸实效)。改名外部包(alias 键 ≠
    // 真名)按键名判,真名形态由 metadata 闸兜底 —— 与行级闸口径一致。
    fn boundary_deps(manifest: &str, dev: bool) -> (Vec<String>, Vec<String>) {
        let mut current = String::new();
        let mut out = Vec::new();
        let mut ext = Vec::new();
        for line in manifest.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                current = trimmed.trim_matches(|c| c == '[' || c == ']').to_string();
                continue;
            }
            if boundary_dep_kind(&current) != Some(dev)
                || trimmed.is_empty()
                || trimmed.starts_with('#')
                || !trimmed.contains('=')
            {
                continue;
            }
            let key = trimmed.split('=').next().unwrap_or("").trim();
            // 兼容 `hermes-core-x.workspace = true` 与 `hermes-core-x = { path = ... }` 两种写法
            let name = key.split('.').next().unwrap_or("").trim();
            let renamed_internal = boundary_renamed(trimmed).is_some();
            if renamed_internal {
                out.push(boundary_renamed(trimmed).expect("renamed checked"));
            } else if let Some(short) = name.strip_prefix("hermes-core-") {
                out.push(short.to_string());
            } else {
                ext.push(name.to_string());
            }
        }
        (out, ext)
    }

    fn boundary_edge_matches(record: &str, left: &str, right: &str) -> bool {
        match record.split_once('>') {
            Some((l, r)) => l.trim() == left && r.trim() == right,
            None => false,
        }
    }

    // 短名映射:本仓 hermes-core-X → X
    let boundary_short = crate_name
        .strip_prefix("hermes-core-")
        .map(str::to_string)
        .unwrap_or_else(|| crate_name.to_string());
    let boundary_edges = boundary_section(&edges_src, "edges");
    let boundary_dev_edges = boundary_section(&edges_src, "dev_edges");
    let boundary_forbids = boundary_section(&edges_src, "forbid_external");
    let (boundary_deps_list, boundary_ext_deps) = boundary_deps(&manifest_src, false);
    let (boundary_dev_deps_list, _boundary_dev_ext) = boundary_deps(&manifest_src, true);

    // 未登记 crate = 违规(新成员必须先入 edges.toml 再入 workspace;防「加了边没人看」)
    assert!(
        boundary_edges.iter().any(|e| e.split('>').next().map(str::trim) == Some(boundary_short.as_str())),
        "boundary: crate `{crate_name}` 未登记于 tools/boundary/edges.toml(LUTETIUM D1;新成员先入清单再入 workspace)"
    );
    for dep in &boundary_deps_list {
        assert!(
            boundary_edges.iter().any(|e| boundary_edge_matches(e, boundary_short.as_str(), dep)),
            "boundary: `{crate_name}` 的 [dependencies] 含未授权内部依赖 hermes-core-{dep}(规则单源 tools/boundary/edges.toml;跨域新边须 ADR)"
        );
    }
    for dep in &boundary_dev_deps_list {
        assert!(
            boundary_dev_edges.iter().any(|e| boundary_edge_matches(e, boundary_short.as_str(), dep)),
            "boundary: `{crate_name}` 的 [dev-dependencies] 含未登记豁免 hermes-core-{dep}(逐行登记于 edges.toml dev_edges 并附理由)"
        );
    }
    for rule in &boundary_forbids {
        if let Some((left, ext)) = rule.split_once('!') {
            if left.trim() == boundary_short.as_str() && boundary_ext_deps.iter().any(|d| d == ext.trim()) {
                panic!(
                    "boundary: `{crate_name}` 的 [dependencies] 禁含 {}(家族禁令;见 edges.toml forbid_external)",
                    ext.trim()
                );
            }
        }
    }
}
