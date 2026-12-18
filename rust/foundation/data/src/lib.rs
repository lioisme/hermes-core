//! # hermes-core-data — 数据系统核心(GRANITE_V1 D4;T4 数据库抽象后)
//!
//! 全仓统一的**方言中立**查询原语层:分页窗口数学、动态过滤拼装与参数收集、
//! 分页结果类型。所有实体列表查询(全局/用户/模型)消费本 crate 的类型,消灭
//! 各仓储手写分页参数解析与多套过滤拼装。
//!
//! ## 围栏(C16)
//!
//! 本 crate 是 foundation 层纯查询原语:**零业务语义、零 Web 层依赖、
//! 零数据库驱动依赖**。T4(2026-12-18)将 SQLite 绑定/执行助手
//! (`BindOne`/`bind_filter`/`run_paged`/`run_paged_tx`/`run_paged_split`/
//! `column_names`)迁至宿主 crate `hermes-router-db`;本 crate 自此零
//! SQLite 后端类型。`sqlx` 依赖仅保留 `derive` 特性(TimeStamp/Outcome 的
//! `#[sqlx(transparent)]` 类型派生;无 runtime、无 backend feature)。
//! 消费方向单向:data ← account、data ← api(网关);任何反向依赖或业务表
//! 知识下沉本层均属违宪。端口形状(trait + async 签名),不属业务表知识下沉
//! —— 实现方 = 统计核心,组合子消费方 = 经济域。
//!
//! ## 消费范式
//!
//! ```ignore
//! let f = Filter::new().cond("u.is_active = ?", Bind::I64(1).into());
//! let page = PageQuery { page: Some(2), page_size: Some(50) }.window();
//! let page: Page<(String, i64)> = hermes_router_db::run_paged(
//!     &pool,
//!     PagedArgs {
//!         count_sql: &format!("SELECT COUNT(*) FROM records u{}", f.where_sql()),
//!         list_sql: &format!(
//!             "SELECT u.name, u.version FROM records u{} ORDER BY u.name COLLATE NOCASE, u.id",
//!             f.where_sql()
//!         ),
//!         filter: &f,
//!         window: page,
//!     },
//! ).await?;
//! // page.meta = PageMeta { total, page, page_size };page.items = Vec<T>
//! ```
//!
//! 响应信封形态(实体键数组 + total/page/page_size)由呈现层决定,本 crate 不约束。

pub mod epoch;
pub use epoch::{Outcome, TimeStamp};

/// 分页查询参数(可由 Web 层查询串直接反序列化;缺省 page=1、page_size=20)。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct PageQuery {
    pub page: Option<u64>,
    pub page_size: Option<u64>,
}

/// 页深上限(平方风暴防线,WO-123 令① N-2):OFFSET 游走成本随页深线性,
/// 无上限页号可被放大成 O(N) 索引遍历。真实翻页深度远达不到 5_000 页
/// (page_size ≤ 100 ⇒ 窗口 ≤ 50 万行),越界页静默钳制(与 page_size 钳制同律)。
pub const MAX_PAGE_DEPTH: u64 = 5_000;

/// 手工 offset 位点共用的页深钳制(`page.unwrap_or(1).max(1)` 后接本函数)。
pub fn clamp_page_depth(page: i64) -> i64 {
    page.clamp(1, MAX_PAGE_DEPTH as i64)
}

impl PageQuery {
    /// 解析并钳制:page ∈ 1..=MAX_PAGE_DEPTH;page_size ∈ 1..=100(缺省 20)。
    pub fn resolve(&self) -> (u64, u64) {
        self.resolve_with_max(100)
    }

    /// 管理员可控上限版(APOGEE_V1 D6.1 `page_size_max`;消费点在端点层
    /// 逐请求读 settings 后传入,本 crate 保持零业务/settings 依赖)。
    pub fn resolve_with_max(&self, page_size_max: u64) -> (u64, u64) {
        let page = clamp_page_depth(self.page.unwrap_or(1) as i64) as u64;
        let page_size = self.page_size.unwrap_or(20).clamp(1, page_size_max);
        (page, page_size)
    }

    /// 解析为 LIMIT/OFFSET 窗口。
    pub fn window(&self) -> PageWindow {
        self.into()
    }

    /// 可控上限版窗口。
    pub fn window_with_max(&self, page_size_max: u64) -> PageWindow {
        let (page, page_size) = self.resolve_with_max(page_size_max);
        PageWindow {
            limit: page_size as i64,
            offset: (page.saturating_sub(1).saturating_mul(page_size)) as i64,
        }
    }
}

/// LIMIT/OFFSET 窗口(数字小者先行语义之外的纯截窗数学)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageWindow {
    pub limit: i64,
    pub offset: i64,
}

impl From<&PageQuery> for PageWindow {
    fn from(q: &PageQuery) -> Self {
        let (page, page_size) = q.resolve();
        PageWindow {
            limit: page_size as i64,
            offset: (page.saturating_sub(1).saturating_mul(page_size)) as i64,
        }
    }
}

/// 分页响应元数据(线上契约字段名 total/page/page_size)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct PageMeta {
    pub total: i64,
    pub page: u64,
    pub page_size: u64,
}

impl PageMeta {
    pub fn of(total: i64, page: u64, page_size: u64) -> Self {
        Self {
            total,
            page,
            page_size,
        }
    }
}

/// 分页结果:`items` 由呈现层装进各自实体键,响应信封形态(实体键数组 +
/// total/page/page_size)由呈现层决定,本 crate 不约束。
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub meta: PageMeta,
}

/// 动态过滤绑定值(覆盖各仓储已知参数类型域;
/// 新类型出现时在此扩展,禁止各仓储自造绑定旁路)。
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    I64(i64),
    F64(f64),
    Text(String),
}

/// 动态 WHERE 条件拼装 + 参数收集(收敛 list_filtered 式手拼 + 逐条件 bind 两遍)。
///
/// `where_sql()` 产出以 `" WHERE "` 起始的片段或空串,可直接拼接进
/// count/list 两条 SQL;`binds()` 按条件追加顺序排列,由宿主
/// `hermes-router-db::run_paged` 统一绑定(LIMIT/OFFSET 追加其后)。
#[derive(Debug, Default, Clone)]
pub struct Filter {
    conds: Vec<String>,
    binds: Vec<Bind>,
}

impl Filter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一个条件;`bind` 为 None 表示该条件为字面量(无参数)。
    pub fn cond(&mut self, sql: &str, bind: Option<Bind>) -> &mut Self {
        self.conds.push(sql.to_string());
        if let Some(b) = bind {
            self.binds.push(b);
        }
        self
    }

    /// 追加一个含多占位符的条件,按序绑定多参数(ZENITH_V1 D9:聚合轨日期条件
    /// = strftime 修饰符 + 比较值双占位)。`binds` 长度必须与 SQL 中 `?` 数一致。
    pub fn cond_binds(&mut self, sql: &str, binds: Vec<Bind>) -> &mut Self {
        self.conds.push(sql.to_string());
        self.binds.extend(binds);
        self
    }

    /// 条件成立才追加(收敛 `if let Some(v) = opt { ... }` 样板)。
    pub fn cond_if(&mut self, active: bool, sql: &str, bind: Option<Bind>) -> &mut Self {
        if active {
            self.cond(sql, bind);
        }
        self
    }

    /// 追加多绑定条件(APOGEE_V1 D1.5:`cond` 的单绑定版不够用时使用,如
    /// `(? IS NULL OR a LIKE ? OR b LIKE ?)` 形态的等值重复绑定)。
    /// 空 `binds` 时行为等同 [`Filter::cond`] 的 `None` 分支(只追加 SQL)。
    pub fn cond_multi(&mut self, sql: &str, binds: Vec<Bind>) -> &mut Self {
        self.conds.push(sql.to_string());
        self.binds.extend(binds);
        self
    }

    /// 追加 `col IN (?, ?, …)` 批量条件(APOGEE_V1 D1.5:N+1 清算的 IN 单发
    /// 原语;空集不追加条件 —— 调用方须自行短路空集查询避免全表命中)。
    pub fn cond_in(&mut self, col: &str, vals: Vec<Bind>) -> &mut Self {
        if vals.is_empty() {
            return self;
        }
        let marks = vec!["?"; vals.len()].join(", ");
        self.conds.push(format!("{col} IN ({marks})"));
        self.binds.extend(vals);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.conds.is_empty()
    }

    /// `" WHERE a = ? AND b LIKE ?"`;无条件时为空串。
    pub fn where_sql(&self) -> String {
        if self.conds.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", self.conds.join(" AND "))
        }
    }

    pub fn binds(&self) -> &[Bind] {
        &self.binds
    }
}

/// run_paged 的输入:count/list 两条 SQL 均已含 filter.where_sql() 拼接结果,
/// list_sql 以 ORDER BY 结尾(LIMIT/OFFSET 由本函数追加并绑定)。
#[derive(Debug, Clone, Copy)]
pub struct PagedArgs<'a> {
    pub count_sql: &'a str,
    pub list_sql: &'a str,
    pub filter: &'a Filter,
    pub window: PageWindow,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WO-123 N-2(令①):页深钳制 —— 越界页静默钳到 MAX_PAGE_DEPTH(平方风暴防线)。
    #[test]
    fn clamp_page_depth_bounds_page() {
        assert_eq!(clamp_page_depth(0), 1);
        assert_eq!(clamp_page_depth(-5), 1);
        assert_eq!(clamp_page_depth(1), 1);
        assert_eq!(clamp_page_depth(4_999), 4_999);
        assert_eq!(clamp_page_depth(5_000), MAX_PAGE_DEPTH as i64);
        assert_eq!(clamp_page_depth(1_000_000_000), MAX_PAGE_DEPTH as i64);
        // PageQuery 全链同样吃钳制(resolve_with_max 单点;i64 域内取值)
        let q = PageQuery {
            page: Some(1_000_000_000),
            page_size: None,
        };
        let (page, _) = q.resolve();
        assert_eq!(page, MAX_PAGE_DEPTH);
    }

    #[test]
    fn page_query_clamps() {
        let q = PageQuery {
            page: Some(0),
            page_size: Some(1000),
        };
        assert_eq!(q.resolve(), (1, 100));
        let q = PageQuery {
            page: None,
            page_size: None,
        };
        assert_eq!(q.resolve(), (1, 20));
        let w = PageQuery {
            page: Some(3),
            page_size: Some(10),
        }
        .window();
        assert_eq!((w.limit, w.offset), (10, 20));
    }

    #[test]
    fn filter_where_sql() {
        let mut f = Filter::new();
        assert_eq!(f.where_sql(), "");
        f.cond("a = ?", Some(Bind::I64(1)));
        f.cond_if(true, "b LIKE ?", Some(Bind::Text("%x%".into())));
        f.cond_if(false, "c = ?", None);
        f.cond("d > 0", None);
        assert_eq!(f.where_sql(), " WHERE a = ? AND b LIKE ? AND d > 0");
        assert_eq!(f.binds().len(), 2);
    }
}
