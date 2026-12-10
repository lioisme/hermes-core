//! 进程内鉴权纪元(CURIUM_V1 D6 / CU-14):用户行与 API 密钥行的**鉴权相关**
//! 变更(停用/启用、token_version 升降、密钥轮换/启停/删除、用户删除)推高
//! 纪元,鉴权关节缓存(http-auth)据此整代失效 —— 进程内**即时**生效,零失效
//! 钩子遗漏风险(变更原语闭集内建 bump);跨实例由关节缓存 30s TTL 兜底。
//!
//! 放 shared = 账户域(宿主账户域 store)与鉴权关节
//! (宿主鉴权关节)共同依赖,零循环;`u64` 包装安全(58 亿年 @1ns/次)。

use std::sync::atomic::{AtomicU64, Ordering};

static AUTH_EPOCH: AtomicU64 = AtomicU64::new(0);

/// 推高纪元(鉴权相关变更原语调用;返回新纪元)。
pub fn bump() -> u64 {
    AUTH_EPOCH.fetch_add(1, Ordering::SeqCst) + 1
}

/// 当前纪元(缓存读取侧比对)。
pub fn current() -> u64 {
    AUTH_EPOCH.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    #[test]
    fn bump_advances_and_current_observes() {
        let before = super::current();
        let a = super::bump();
        assert_eq!(super::current(), before + 1);
        assert!(a > before);
        super::bump();
        assert_eq!(super::current(), before + 2);
    }
}
