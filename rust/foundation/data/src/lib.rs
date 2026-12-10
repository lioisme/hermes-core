//! # hermes-core-data — 数据系统核心(GRANITE_V1 D4)
//!
//! 全仓统一的查询原语层:分页窗口数学、动态过滤拼装与参数收集、count+page
//! 两段式执行器。所有实体列表查询(全局/用户/模型)经本 crate 落地,消灭各仓储
//! 手写 `COUNT(*) + LIMIT ? OFFSET ?` 两段式与呈现层多套分页参数解析。
//!
//! ## 围栏(C16)
//!
//! 本 crate 是 foundation 层纯查询原语:**零业务语义、零 Web 层依赖、
//! 零驱动依赖**,仅依赖 sqlx(sqlite runtime)与 shared(foundation 内
//! 时间单源;APOGEE_V1 epoch 类型)。消费方向单向:data ← account、
//! data ← api(网关);任何反向依赖或业务表知识下沉本层均属违宪。
//! 端口形状(trait + async 签名),不属业务表知识下沉 —— 实现方 =
//! 统计核心,组合子消费方 = 经济域。
//!
//! ## 消费范式
//!
//! ```ignore
//! let f = Filter::new().cond("u.is_active = ?", Bind::I64(1).into());
//! let page = PageQuery { page: Some(2), page_size: Some(50) }.window();
//! let page: Page<(String, i64)> = run_paged(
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

use sqlx::sqlite::{Sqlite, SqliteArguments, SqliteRow};
use sqlx::{Acquire, Column, FromRow, Row};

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

/// sqlx 三种查询包装器(Query/QueryAs/QueryScalar)的统一绑定口:
/// 各自持有固有 `bind` 返回 Self,泛型收敛需此 trait(避免 Deref 后类型塌缩)。
pub trait BindOne<'q>: Sized {
    fn bind_one(self, b: Bind) -> Self;
}

macro_rules! bind_one_match {
    ($self:expr, $b:expr) => {
        match $b {
            Bind::I64(v) => $self.bind(v),
            Bind::F64(v) => $self.bind(v),
            Bind::Text(v) => $self.bind(v),
        }
    };
}

impl<'q> BindOne<'q> for sqlx::query::Query<'q, Sqlite, SqliteArguments<'q>> {
    fn bind_one(self, b: Bind) -> Self {
        bind_one_match!(self, b)
    }
}

impl<'q, O: Send + Unpin> BindOne<'q> for sqlx::query::QueryAs<'q, Sqlite, O, SqliteArguments<'q>> {
    fn bind_one(self, b: Bind) -> Self {
        bind_one_match!(self, b)
    }
}

impl<'q, O: Send + Unpin> BindOne<'q>
    for sqlx::query::QueryScalar<'q, Sqlite, O, SqliteArguments<'q>>
{
    fn bind_one(self, b: Bind) -> Self {
        bind_one_match!(self, b)
    }
}

/// 动态 WHERE 条件拼装 + 参数收集(收敛 list_filtered 式手拼 + 逐条件 bind 两遍)。
///
/// `where_sql()` 产出以 `" WHERE "` 起始的片段或空串,可直接拼接进
/// count/list 两条 SQL;`binds()` 按条件追加顺序排列,由 [`run_paged`]
/// 统一绑定(LIMIT/OFFSET 追加其后)。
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

/// count + page 两段式统一执行器:同连接先 COUNT 后截窗查询,行映射交给
/// 调用方类型(`T: FromRow`,元组与结构体皆可)。
///
/// `A: Acquire` 同时接受 `&SqlitePool` 与 `&mut Transaction<Sqlite>`
/// (事务内分页零内联旁路的根因解法)。
pub async fn run_paged<'a, 'e, A, T>(conn: A, args: PagedArgs<'_>) -> sqlx::Result<Page<T>>
where
    A: Acquire<'a, Database = Sqlite>,
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    let mut c = conn.acquire().await?;
    run_paged_tx(&mut c, args).await
}

/// 明确连接类型避免 `Acquire` 高阶生命周期在 Axum `Send` 边界失配。
pub async fn run_paged_tx<T>(
    c: &mut sqlx::SqliteConnection,
    args: PagedArgs<'_>,
) -> sqlx::Result<Page<T>>
where
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    let total: i64 = {
        let mut q = sqlx::query_scalar::<_, i64>(args.count_sql);
        for b in args.filter.binds() {
            q = q.bind_one(b.clone());
        }
        q.fetch_one(&mut *c).await?
    };
    let list_sql = format!("{} LIMIT ? OFFSET ?", args.list_sql.trim_end());
    let mut q = sqlx::query_as::<_, T>(&list_sql);
    for b in args.filter.binds() {
        q = q.bind_one(b.clone());
    }
    let items = q
        .bind(args.window.limit)
        .bind(args.window.offset)
        .fetch_all(&mut *c)
        .await?;
    let (page, page_size) = (
        (args.window.offset / args.window.limit.max(1)).max(0) as u64 + 1,
        args.window.limit as u64,
    );
    Ok(Page {
        items,
        meta: PageMeta::of(total, page, page_size),
    })
}

/// 非分页场景的绑定辅助:把 [`Filter`] 收集的参数依序绑到任意执行语句上。
pub fn bind_filter<'q, Q: BindOne<'q>>(mut q: Q, filter: &Filter) -> Q {
    for b in filter.binds() {
        q = q.bind_one(b.clone());
    }
    q
}

/// **双轨分页**:total 与 list 由不同谓词/不同表派生时的统一执行器。
///
/// 背景(APOGEE_V1 D2.2「一切聚合读 rollup」+ 不变量 V5):明细行数在
/// 百万行级区间下由明细扫描得数需 ~75ms,而 `SUM(rollup.calls)` 因 V5
/// 恒等(<1ms)给出同一答案 —— 但 `list` 必须仍读明细(行级第一性数据),
/// 两轨谓词也不相同(rollup 侧归因空值以 `''`/`0` 哨兵落位)。
/// [`run_paged`] 假定两段共用一个 [`Filter`],此处显式接受**两个**谓词。
///
/// `list_sql` 以 ORDER BY 结尾(LIMIT/OFFSET 由本函数追加并绑定)。
pub async fn run_paged_split<'a, 'e, A, T>(
    conn: A,
    count_sql: &str,
    count_filter: &Filter,
    list_sql: &str,
    list_filter: &Filter,
    window: PageWindow,
) -> sqlx::Result<Page<T>>
where
    A: Acquire<'a, Database = Sqlite>,
    T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
{
    let mut c = conn.acquire().await?;
    let total: i64 = bind_filter(sqlx::query_scalar::<_, i64>(count_sql), count_filter)
        .fetch_one(&mut *c)
        .await?;
    let list_sql = format!("{} LIMIT ? OFFSET ?", list_sql.trim_end());
    let items = bind_filter(sqlx::query_as::<_, T>(&list_sql), list_filter)
        .bind(window.limit)
        .bind(window.offset)
        .fetch_all(&mut *c)
        .await?;
    let (page, page_size) = (
        (window.offset / window.limit.max(1)).max(0) as u64 + 1,
        window.limit as u64,
    );
    Ok(Page {
        items,
        meta: PageMeta::of(total, page, page_size),
    })
}

/// 连接列名提取(migration/形状断言等测试基建复用;生产路径不依赖)。
pub fn column_names(row: &SqliteRow) -> Vec<String> {
    row.columns().iter().map(|c| c.name().to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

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

    async fn pool() -> (sqlx::SqlitePool, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data-core.db");
        let p = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL, score INTEGER NOT NULL)",
        )
        .execute(&p)
        .await
        .unwrap();
        for i in 0..37 {
            sqlx::query("INSERT INTO t (name, score) VALUES (?, ?)")
                .bind(format!("row{i:02}"))
                .bind(i)
                .execute(&p)
                .await
                .unwrap();
        }
        (p, dir)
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

    #[tokio::test]
    async fn run_paged_count_window_and_binds() {
        let (p, _dir) = pool().await;
        let mut f = Filter::new();
        f.cond("score >= ?", Some(Bind::I64(10)));
        let page: Page<(i64, String, i64)> = run_paged(
            &p,
            PagedArgs {
                count_sql: &format!("SELECT COUNT(*) FROM t{}", f.where_sql()),
                list_sql: &format!(
                    "SELECT id, name, score FROM t{} ORDER BY name COLLATE NOCASE, id",
                    f.where_sql()
                ),
                filter: &f,
                window: PageQuery {
                    page: Some(2),
                    page_size: Some(10),
                }
                .window(),
            },
        )
        .await
        .unwrap();
        // score ∈ 10..=36 共 27 行;第 2 页 = row20..row29
        assert_eq!(page.meta.total, 27);
        assert_eq!(page.meta.page, 2);
        assert_eq!(page.meta.page_size, 10);
        assert_eq!(page.items.len(), 10);
        assert_eq!(page.items[0].1, "row20");
        assert_eq!(page.items[9].1, "row29");
    }

    #[tokio::test]
    async fn run_paged_without_filter() {
        let (p, _dir) = pool().await;
        let f = Filter::new();
        let page: Page<(i64,)> = run_paged(
            &p,
            PagedArgs {
                count_sql: "SELECT COUNT(*) FROM t",
                list_sql: "SELECT id FROM t ORDER BY id",
                filter: &f,
                window: PageQuery::default().window(),
            },
        )
        .await
        .unwrap();
        assert_eq!(page.meta.total, 37);
        assert_eq!(page.items.len(), 20);
    }

    #[tokio::test]
    async fn transaction_paging_future_is_send() {
        fn require_send<T: Send>(future: T) -> T {
            future
        }
        let (p, _dir) = pool().await;
        let mut tx = p.begin().await.unwrap();
        let filter = Filter::new();
        let page: Page<(i64,)> = require_send(run_paged_tx(
            &mut tx,
            PagedArgs {
                count_sql: "SELECT COUNT(*) FROM t",
                list_sql: "SELECT id FROM t ORDER BY id",
                filter: &filter,
                window: PageWindow {
                    limit: 5,
                    offset: 0,
                },
            },
        ))
        .await
        .unwrap();
        assert_eq!(page.meta.total, 37);
        assert_eq!(page.items.len(), 5);
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn run_paged_in_transaction() {
        let (p, _dir) = pool().await;
        let mut tx = p.begin().await.unwrap();
        let f = Filter::new();
        let page: Page<(i64,)> = run_paged(
            &mut tx,
            PagedArgs {
                count_sql: "SELECT COUNT(*) FROM t",
                list_sql: "SELECT id FROM t ORDER BY id",
                filter: &f,
                window: PageQuery {
                    page: Some(1),
                    page_size: Some(5),
                }
                .window(),
            },
        )
        .await
        .unwrap();
        assert_eq!(page.items.len(), 5);
        tx.rollback().await.unwrap();
    }

    /// APOGEE_V1 D2.2:双轨分页 —— total 谓词与 list 谓词可不同源
    /// (total 走预聚合 `''`/`0` 哨兵表,list 走明细真实值)。
    #[tokio::test]
    async fn run_paged_split_uses_independent_filters() {
        let (p, _dir) = pool().await;
        // 哨兵表:模拟 rollup(归因空值以 0 落位),只存「每 score 桶的行数」
        sqlx::query("CREATE TABLE agg (score INTEGER PRIMARY KEY, calls INTEGER NOT NULL)")
            .execute(&p)
            .await
            .unwrap();
        sqlx::query("INSERT INTO agg (score, calls) SELECT score, COUNT(*) FROM t GROUP BY score")
            .execute(&p)
            .await
            .unwrap();

        let mut count_filter = Filter::new();
        count_filter.cond("a.score >= ?", Some(Bind::I64(0)));
        let mut list_filter = Filter::new();
        list_filter.cond("t.score >= ?", Some(Bind::I64(0)));

        let page: Page<(i64, String, i64)> = run_paged_split(
            &p,
            &format!(
                "SELECT COALESCE(SUM(a.calls), 0) FROM agg a{}",
                count_filter.where_sql()
            ),
            &count_filter,
            &format!(
                "SELECT id, name, score FROM t{} ORDER BY name COLLATE NOCASE, id",
                list_filter.where_sql()
            ),
            &list_filter,
            PageQuery {
                page: Some(1),
                page_size: Some(7),
            }
            .window(),
        )
        .await
        .unwrap();
        // 两轨同源:total 由聚合表求和(37 个 score 桶各 1 行),列表由明细
        // 截窗 —— 二者语义一致(此处故意的不同谓词别名即双轨分离的证据)
        assert_eq!(page.meta.total, 37);
        assert_eq!(page.meta.page, 1);
        assert_eq!(page.items.len(), 7);
        assert_eq!(page.items[0].1, "row00");
        assert_eq!(page.items[6].1, "row06");
    }
}
