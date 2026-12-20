//! 路由策略引擎(BP 6.1;NEODYMIUM_V1 ADR-ND-1 迁址 D-15,候选类型改为
//! 决策面值类型 [`RouteLeg`] —— 零 SQL 行类型,快照由组合根投影)。
//!
//! 平台模型的分流策略只有两种(OGANESSON_V1 T3.2;实现与注册表在 [`crate::policy`]):
//! * `ordered`(缺省):按分流位置依次尝试,被拒即顺延下一支 —— 上游不自报繁忙/空闲,
//!   平台模型按序问过去,空闲则接待;
//! * `weighted`:按 priority 升序分层,同层内按 weight 平滑加权轮询选首,其余按权重降序兜底。
//!
//! 旧词表(`priority_weight` / `weighted_round_robin` / `random` / `least_inflight` /
//! `failover` / `least_cost`)由 [`crate::policy::RoutePolicyKind::parse`] 按就近语义归并,
//! 只为迁移前的旧行兜底。
//!
//! **游标计费与序列生成分离(CADMIUM_V1 R9b,V-011 / AC-17)**:[`select_order`]
//! 是纯 peek —— 读游标决定「谁排第一」,不改任何状态;游标推进发生在编排环的
//! **实际尝试落点**([`RotationState::charge`],每条真正发起出站尝试的路由恰一次)。
//! 旧形态在生成序列时就给每层/每位置记一次轮转:高层头、WRR 兜底位、被本地过滤
//! 器(冷却/停用/协议)跳过的头,全都从没被打过却消耗了权重 —— 「权重 75/25」
//! 的承诺被 failover 打折。层(优先级分组)的定义只住在 [`RotationState`]:
//! 计划期把每条路由所属层的 (id, weight) 全集记入,计费按这份快照施轮,
//! invoke 两链零层规则副本(一名一值,不因计费点搬家而出现第二份分组逻辑)。

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;

/// 路由腿的决策面投影(D-15 值类型;组合根从 DB 行按需投影,零 SQL 类型
/// 入核心)。序语义只吃六枚事实:id / 物理模型锚 / 权重 / 优先级 / 分流位置 / 启停位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLeg {
    pub id: i64,
    pub physical_model_id: i64,
    pub weight: i64,
    pub priority: i64,
    /// 分流位置(越小越先;`ordered` 策略的序键,同位按 id 升序)。
    pub position: i64,
    pub is_active: i64,
}

/// 一个作用域(平台模型,或凭证策略下的提供商)的旋转状态:SWRR 累加器 + 计划期层集。
#[derive(Default)]
struct VmRotation {
    /// SWRR 累加器(成员 id -> current_weight)。
    cursors: HashMap<i64, i64>,
    /// 计划期记住的层集:成员 id -> 该成员所属层的全体 (成员 id, weight)。
    /// 计费按这份快照施轮 ⇒ 「层」只有一个住址;路由删除/停用后下一次计划
    /// 即重建本映射,陈旧快照上的 charge 自然失明(no-op),无需单独清扫。
    tiers: HashMap<i64, Arc<[(i64, i64)]>>,
}

/// 平滑加权轮询的进程内旋转状态:作用域 id -> [`VmRotation`]。
/// 路由层以 virtual_model_id 为作用域;凭证层的加权策略经 [`crate::planning::KeyRotation`]
/// 以 channel_id 为作用域另持一份(两张表的 id 会撞,不共用)。
#[derive(Default)]
pub struct RotationState(Mutex<HashMap<i64, VmRotation>>);

impl RotationState {
    /// SWRR peek:argmax(c_i + w_i),零副作用。
    /// 同分取先遇到者(与既有轮次语义一致:严格大于才让位)。
    fn peek_swrr(cursors: &HashMap<i64, i64>, members: &[(i64, i64)]) -> usize {
        let mut best = 0usize;
        let mut best_weight = i64::MIN;
        for (i, (id, weight)) in members.iter().enumerate() {
            let cur = cursors.get(id).copied().unwrap_or(0) + weight;
            if cur > best_weight {
                best_weight = cur;
                best = i;
            }
        }
        best
    }

    /// 计划期登记:按 `live` 修剪累加器(只留当前在册成员 = 结构性无泄漏),
    /// 重建 `members` 这一层的快照,返回 SWRR peek 的层内序号。游标**不改**:计费在尝试落点。
    /// `live` 与 `members` 分开给:多分层的作用域逐层 peek,别层的累加器不能被本层修剪掉。
    pub(crate) fn peek(&self, scope: i64, live: &[i64], members: &[(i64, i64)]) -> usize {
        let mut state = self.0.lock();
        let vm = state.entry(scope).or_default();
        vm.cursors.retain(|rid, _| live.contains(rid));
        let peers: Arc<[(i64, i64)]> = members.to_vec().into();
        for (rid, _) in peers.iter() {
            vm.tiers.insert(*rid, Arc::clone(&peers));
        }
        Self::peek_swrr(&vm.cursors, members)
    }

    /// 路由层的计划期登记(层 = 同一优先级的活跃腿)。
    pub(crate) fn plan_tier(&self, vm_id: i64, active_ids: &[i64], tier: &[&RouteLeg]) -> usize {
        let members: Vec<(i64, i64)> = tier.iter().map(|r| (r.id, r.weight.max(0))).collect();
        self.peek(vm_id, active_ids, &members)
    }

    /// 无旋转态的策略(`ordered`)与空候选集:整项移除,
    /// 之后 [`RotationState::charge`] 自然 no-op(策略切走后旧游标必须失明)。
    pub(crate) fn forget(&self, scope: i64) {
        self.0.lock().remove(&scope);
    }

    /// 实际尝试落点的游标计费(CADMIUM_V1 R9b):该候选所属层内记一次
    /// 「强制选中」SWRR 轮 —— 全层累加 weight,然后只从**本候选**减去总重
    /// (它是被真实使用的那条腿;未尝试的同伴只累加不减免 = 权重不被消耗,
    /// 它们的"应得份额"反而随累加更近了)。
    ///
    /// 收敛性:健康路径(尝试 = peek 选中)下强制轮 ≡ 标准 SWRR 轮,长期分布
    /// 严格收敛于权重比例;failover 轮不改变各候选的份额账目。计划与计费之间
    /// 路由表被并发编辑时按计划期快照施轮(单请求内自洽;管理员编辑与在途
    /// 请求相撞的一次性账目偏移,同 Key 游标/RotationState 在册口径)。
    pub fn charge(&self, scope: i64, member: i64) {
        let mut state = self.0.lock();
        let Some(vm) = state.get_mut(&scope) else {
            return;
        };
        let Some(peers) = vm.tiers.get(&member).cloned() else {
            return;
        };
        let total: i64 = peers.iter().map(|(_, w)| *w).sum();
        if total <= 0 {
            return;
        }
        for (rid, w) in peers.iter() {
            *vm.cursors.entry(*rid).or_insert(0) += *w;
        }
        if let Some(c) = vm.cursors.get_mut(&member) {
            *c -= total;
        }
        // 钳位:标准 SWRR(减免位 = argmax)天然保持 c ∈ [−total, w_i];强制轮在
        // 「候选被持续本地跳过」的形态下(R5 冷却让位/停用过滤)会让它只进不出
        // ⇒ 无界发散,恢复后又出现等量追赶风暴(长冷却后霸屏)。钳回自然域把
        // 追赶压缩成有界补涨;健康路径永远碰不到钳位,收敛算术不受影响。
        for (rid, w) in peers.iter() {
            if let Some(c) = vm.cursors.get_mut(rid) {
                *c = (*c).clamp(-total, *w);
            }
        }
    }
}

/// 「首把/首支 = SWRR peek 选中的那一位,其余按权重降序(稳定)」的下标序。
/// 权重按**原值**比较(与迁移前的兜底序逐位相同:负权之间的并列靠稳定序保持入参序)。
/// 首位之后的兜底序不是 SWRR 续位 —— 旧形态每个续位都要记一次轮转,正是 V-011 的载体。
pub fn head_first(head: usize, weights: &[i64]) -> Vec<usize> {
    let mut rest: Vec<usize> = (0..weights.len()).filter(|i| *i != head).collect();
    rest.sort_by_key(|i| std::cmp::Reverse(weights[*i]));
    let mut out = Vec::with_capacity(weights.len());
    out.push(head);
    out.extend(rest);
    out
}

/// 生成尝试序列(调用方按序尝试,被拒顺延)。
///
/// CADMIUM_V1 R9b:本函数是**纯计划** —— 层内 SWRR 只决定「谁排第一」,
/// 不推进任何游标。
///
/// PRASEODYMIUM_V1 V-RG1(ADR-P1):本函数是**旧 API 门面** —— 策略串
/// 解析与分派单点 = [`crate::policy`] 注册表(`RoutePolicyKind::parse` 内含
/// 退役词表归并与未知值回落缺省语义)。
pub fn select_order(
    strategy: &str,
    vm_id: i64,
    routes: &[RouteLeg],
    rotation: &RotationState,
) -> Vec<RouteLeg> {
    let ctx = crate::policy::PolicyCtx::new(vm_id, rotation);
    crate::policy::route_policy(crate::policy::RoutePolicyKind::parse(strategy)).order(routes, &ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leg(id: i64, weight: i64, priority: i64) -> RouteLeg {
        RouteLeg {
            id,
            physical_model_id: id * 10,
            weight,
            priority,
            position: 0,
            is_active: 1,
        }
    }

    /// 游标快照(白盒:计费语义的判据面 —— 计划期零写、计费恰一减免)。
    fn cursors(rot: &RotationState, vm_id: i64) -> HashMap<i64, i64> {
        rot.0
            .lock()
            .get(&vm_id)
            .map(|vm| vm.cursors.clone())
            .unwrap_or_default()
    }

    #[test]
    fn empty_and_inactive_filtered() {
        let rot = RotationState::default();
        assert!(select_order("ordered", 1, &[], &rot).is_empty());
        let mut off = leg(1, 100, 0);
        off.is_active = 0;
        assert!(select_order("weighted", 1, &[off], &rot).is_empty());
    }

    #[test]
    fn weighted_orders_tiers_by_priority() {
        let rot = RotationState::default();
        let routes = vec![leg(1, 50, 5), leg(2, 70, 0), leg(3, 30, 0)];
        let order = select_order("weighted", 1, &routes, &rot);
        assert_eq!(order[0].priority, 0);
        assert_eq!(order[1].priority, 0);
        assert_eq!(order[2].priority, 5);
    }

    #[test]
    fn swrr_converges_to_weights() {
        // AC-17a:健康路径(计划 → 尝试首个 → 计费首个)1000 轮,70/30 首位
        // 命中 ∈ [650, 750] —— 计费点搬到尝试落点后收敛承诺不变。
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        let mut counts = HashMap::new();
        for _ in 0..1000 {
            let order = select_order("weighted", 1, &routes, &rot);
            rot.charge(1, order[0].id);
            *counts.entry(order[0].id).or_insert(0) += 1;
        }
        let first = counts[&1];
        assert!(
            (650..=750).contains(&first),
            "swrr distribution off: {first}"
        );
    }

    #[test]
    fn plan_is_charge_free_and_charge_relieves_only_attempted() {
        // AC-17b(计费语义判据):计划零写;计费只减免**被尝试**的那条;
        // 未尝试的同伴只累加(应得份额更近)不被消耗;下一次计划仍零写。
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        let order = select_order("weighted", 1, &routes, &rot);
        assert!(cursors(&rot, 1).is_empty(), "计划期不得推进任何游标");
        // 顺延形态:头(A)被拒绝,实际尝试的是序列第二位(B)
        rot.charge(1, order[1].id);
        let c = cursors(&rot, 1);
        assert_eq!(c[&2], 30 - 100, "被尝试者恰一减免");
        assert_eq!(c[&1], 70, "未尝试者只累加,权重不被消耗");
        let _ = select_order("weighted", 1, &routes, &rot);
        assert_eq!(cursors(&rot, 1), c, "第二次计划仍零写");
    }

    #[test]
    fn falling_through_to_the_next_tier_never_consumes_unused_candidates() {
        // AC-17b(端到端形态):高层头在低层健康期间**零计费** ——
        // 阶段一 300 轮只有 tier-0 被尝试,tier-1 游标必须原封未动;
        // 阶段二 tier-0 全灭,failover 到 tier-1 的头分布从 pristine 状态
        // 起算并收敛于 75/25(旧形态计划期就给 tier-1 记轮 ⇒ 起点 ≠ pristine)。
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 75, 1), leg(3, 25, 1)];
        for _ in 0..300 {
            let order = select_order("weighted", 1, &routes, &rot);
            assert_eq!(order[0].id, 1, "tier-0 单候选恒为头");
            rot.charge(1, order[0].id);
        }
        let c = cursors(&rot, 1);
        assert!(!c.contains_key(&2) && !c.contains_key(&3), "未尝试层零消耗");
        let mut counts = HashMap::new();
        for _ in 0..1000 {
            let order = select_order("weighted", 1, &routes, &rot);
            rot.charge(1, order[1].id);
            *counts.entry(order[1].id).or_insert(0) += 1;
        }
        let b = counts[&2];
        assert!((700..=800).contains(&b), "tier-1 failover 分布 off: {b}");
    }

    #[test]
    fn sustained_skip_catch_up_is_bounded() {
        // AC-17b(钳位):A 被持续本地跳过(R5 冷却形态)时只累加不减免,
        // 钳位把恢复后的追赶压成有界补涨 —— 无钳位时 1000 轮跳过会让 A
        // 恢复后连霸 ~2300 个头,B 首现要等几千轮;钳位下 10 轮内必然回转,
        // 且随后长窗分布仍收敛 70/30。
        let rot = RotationState::default();
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0)];
        for _ in 0..1000 {
            let order = select_order("weighted", 1, &routes, &rot);
            rot.charge(1, order[1].id); // A 冷却:只有 B 被尝试
        }
        let mut b_within_10 = 0;
        for _ in 0..10 {
            let order = select_order("weighted", 1, &routes, &rot);
            rot.charge(1, order[0].id); // A 恢复:健康路径
            if order[0].id == 2 {
                b_within_10 += 1;
            }
        }
        assert!(b_within_10 >= 1, "恢复后追赶无界(B 未在 10 轮内回转)");
        let mut a = 0;
        for _ in 0..1000 {
            let order = select_order("weighted", 1, &routes, &rot);
            rot.charge(1, order[0].id);
            if order[0].id == 1 {
                a += 1;
            }
        }
        assert!((650..=750).contains(&a), "恢复后分布 off: {a}");
    }

    #[test]
    fn ordered_is_the_position_sequence() {
        // OGANESSON_V1 T3.2(要求②):上游不自报繁忙/空闲 —— 平台模型按分流位置依次问,
        // 同位按 id 升序;权重与优先级不参与。
        let rot = RotationState::default();
        let mut routes = vec![leg(5, 100, 0), leg(3, 1, 9), leg(4, 50, 1)];
        routes[0].position = 20;
        routes[1].position = 10;
        routes[2].position = 10;
        let order = select_order("ordered", 1, &routes, &rot);
        assert_eq!(
            order.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![3, 4, 5],
            "位置升序,同位 id 升序"
        );
    }

    #[test]
    fn legacy_names_map_onto_the_two_policies() {
        // 退役词表按就近语义归并:迁移前的旧行在迁移 SQL 跑过之前也按新口径运行。
        let routes = vec![leg(1, 70, 0), leg(2, 30, 0), leg(3, 1, 9)];
        let seq = |strategy: &str| {
            select_order(strategy, 1, &routes, &RotationState::default())
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>()
        };
        for legacy in [
            "priority_weight",
            "weighted_round_robin",
            "random",
            "least_inflight",
        ] {
            assert_eq!(seq(legacy), seq("weighted"), "{legacy} ⇒ weighted");
        }
        for legacy in ["failover", "least_cost"] {
            assert_eq!(seq(legacy), seq("ordered"), "{legacy} ⇒ ordered");
        }
        assert_eq!(seq("nonsense"), seq("ordered"), "未知值回落缺省 = ordered");
    }
}
