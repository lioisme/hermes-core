//! 单源 SSE 侧解析器(TUNGSTEN_V1 D8)。
//!
//! ## 为什么是"侧"解析器
//! 网关流式腿对客户端是**字节保真透传**(V10:egress == ingress 时除 `model`
//! 与 usage 选项外逐字节保真)——透传必须产出**原始行字节**;而
//! `eventsource-stream` 等标准件输出的是解析后的 `Event` 模型,采用即意味着
//! 重新序列化(CRLF 归一、注释丢失、字段序规范化),字节保真契约在结构上
//! 不可保持。故解析器定位为**侧解析**:透传行路径原样保留,本模块只消费
//! 同一批行做 `data:` 载荷提取(usage 计费旁路 / 方言翻译),原三协议
//! 脚手架的重复实现(5+ 处)收口于此。
//!
//! ## SSE 规范覆盖面(如实登记的子集)
//! * ✅ `data:` 字段(含可选单空格前缀)、**多行 data 按 `\n` join**(RFC 9110
//!   无关,SSE 规范语义;旧实现逐行独立解析,CRLF/多行上游会丢 usage);
//! * ✅ CRLF 行尾容忍(透传字节不动,仅解析面剥 `\r`);
//! * ✅ `:` 注释行忽略(不终结 record);
//! * ✅ `event:`/`id:`/`retry:` 字段忽略且**不**终结 record(规范:record 由
//!   空行终结;OpenAI/Anthropic/Responses 三方言实际只用默认 message 事件);
//! * ✅ 流尾未以空行收尾的挂起 data 按 EOF 交付(`finish`,与旧尾帧容忍对齐)。
//!
//! 驱动无状态宪法(C9)不适用:本解析器是**单次调用内**的请求级状态,
//! 生命周期 = 一条流,不跨请求共享。

/// 一条已终结 record 的 `data:` 载荷(多行按 `\n` join;`data:` 前缀与可选
/// 单空格已剥除)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsePayload {
    pub data: String,
}

/// 单行字节硬上限(IRIDIUM_V1 D3.4 / IR-R12)。异常或恶意上游可持续发无换行
/// 字节流,旧形 `pending` 无上限 ⇒ 单请求内存无界增长。1 MiB 是任何合法
/// SSE 帧的高水位(最长的多模态 base64 delta 亦远低于此)。
pub const SSE_MAX_LINE_BYTES: usize = 1 << 20;
/// 单 record(空行终结前累积的 data 行)硬上限。8 MiB 覆盖多行 data 拼接。
pub const SSE_MAX_RECORD_BYTES: usize = 8 << 20;

/// 请求级 SSE 侧解析状态。
#[derive(Debug, Default)]
pub struct SseSideParser {
    /// 未成行字节缓冲(`feed_bytes` 路径;`line` 路径不用)。
    pending: Vec<u8>,
    /// 当前 record 累积的 data 行(空行终结时 join 交付)。
    data_lines: Vec<String>,
    /// 当前 record 已累积字节数(与 `data_lines` 同增同清)。
    record_bytes: usize,
    /// 是否发生过上限截断(调用方可据此把该流判为上游异常)。
    overflowed: bool,
}

impl SseSideParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入**原始字节块**(内部行切分;供非透传消费者使用 —— 回聚/翻译路径
    /// 不需要产出原始行)。返回按序终结的 record 载荷。
    pub fn feed_bytes(&mut self, chunk: &[u8]) -> Vec<SsePayload> {
        self.pending.extend_from_slice(chunk);
        // IRIDIUM_V1 D3.4(IR-R12):无换行的超长块 = 非法帧;丢弃并置位。
        if self.pending.len() > SSE_MAX_LINE_BYTES {
            self.pending.clear();
            self.overflowed = true;
        }
        let mut out = Vec::new();
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=pos).collect();
            if let Some(payload) = self.line(&line) {
                out.push(payload);
            }
        }
        out
    }

    /// 喂入一条**完整行**(由调用方的行切分路径原样传入,含 `\n` / `\r\n` 尾)。
    /// 空行终结 record:有累积 data → 返回载荷;否则 None(纯空行/仅注释 record)。
    pub fn line(&mut self, raw: &[u8]) -> Option<SsePayload> {
        // 剥行尾(解析面;透传字节由调用方持有,不受影响)
        let line = strip_eol(raw);
        // 空行 = record 终结符
        if line.is_empty() {
            return self.take_block();
        }
        // 注释行(RFC:以 `:` 起始)忽略,不终结、不参与累积
        if line.starts_with(b":") {
            return None;
        }
        if let Some(rest) = line.strip_prefix(b"data:") {
            let mut value = String::from_utf8_lossy(rest).into_owned();
            // 可选单空格前缀(`data: xxx` 与 `data:xxx` 同义)
            if let Some(stripped) = value.strip_prefix(' ') {
                value = stripped.to_string();
            }
            self.record_bytes = self.record_bytes.saturating_add(value.len());
            if self.record_bytes > SSE_MAX_RECORD_BYTES {
                // 单 record 超上限:丢弃累积并置位,防止无界增长。
                self.data_lines.clear();
                self.record_bytes = 0;
                self.overflowed = true;
                return None;
            }
            self.data_lines.push(value);
            return None;
        }
        // `event:` / `id:` / `retry:` 及未知字段:忽略,不终结 record
        None
    }

    /// 流结束:冲刷残行并交付未以空行收尾的挂起 data(规范容忍;旧行为对齐)。
    pub fn finish(&mut self) -> Option<SsePayload> {
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            if let Some(payload) = self.line(&line) {
                // 残行本身终结了一个 record(以空行结尾的形态不可能——无 \n),
                // 直接返回;挂起 data 不可能同时存在
                return Some(payload);
            }
        }
        self.take_block()
    }

    /// 是否发生过上限截断(一旦置位,本请求的流应判为上游异常)。
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// 交付并复位当前 record。
    fn take_block(&mut self) -> Option<SsePayload> {
        self.record_bytes = 0;
        if self.data_lines.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut self.data_lines).join("\n");
        Some(SsePayload { data })
    }
}

fn strip_eol(raw: &[u8]) -> &[u8] {
    let mut line = raw;
    if let Some(rest) = line.strip_suffix(b"\n") {
        line = rest;
    }
    if let Some(rest) = line.strip_suffix(b"\r") {
        line = rest;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(p: &mut SseSideParser, bytes: &[u8]) -> Vec<SsePayload> {
        let mut out = Vec::new();
        for line in split_lines(bytes) {
            if let Some(payload) = p.line(line) {
                out.push(payload);
            }
        }
        if let Some(payload) = p.finish() {
            out.push(payload);
        }
        out
    }

    /// 按调用方(透传路径)的切分方式切行:含行尾字节。
    fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
        let mut lines = Vec::new();
        let mut rest = bytes;
        while let Some(pos) = rest.iter().position(|&b| b == b'\n') {
            let (line, tail) = rest.split_at(pos + 1);
            lines.push(line);
            rest = tail;
        }
        if !rest.is_empty() {
            lines.push(rest);
        }
        lines
    }

    #[test]
    fn single_line_lf_records() {
        let mut p = SseSideParser::new();
        let out = feed_all(&mut p, b"data: {\"a\":1}\n\ndata: [DONE]\n\n");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].data, "{\"a\":1}");
        assert_eq!(out[1].data, "[DONE]");
    }

    #[test]
    fn crlf_line_endings_are_parsed() {
        // 旧实现缺陷:CRLF 上游的载荷尾带 \r,JSON 解析失败 ⇒ usage 丢失
        let mut p = SseSideParser::new();
        let out = feed_all(&mut p, b"data: {\"usage\":{\"total\":5}}\r\n\r\n");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "{\"usage\":{\"total\":5}}");
    }

    #[test]
    fn multi_line_data_joins_with_newline() {
        let mut p = SseSideParser::new();
        let out = feed_all(&mut p, b"data: {\"a\":\ndata: 1}\n\n");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "{\"a\":\n1}");
    }

    #[test]
    fn comments_and_other_fields_do_not_terminate_records() {
        let mut p = SseSideParser::new();
        let out = feed_all(
            &mut p,
            b": keepalive\ndata: {\"n\":1}\nevent: message\nid: 42\nretry: 1000\n\n",
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "{\"n\":1}");
    }

    #[test]
    fn no_space_after_colon_is_valid() {
        let mut p = SseSideParser::new();
        let out = feed_all(&mut p, b"data:{\"a\":1}\n\n");
        assert_eq!(out[0].data, "{\"a\":1}");
    }

    #[test]
    fn tail_without_blank_line_is_delivered_on_finish() {
        let mut p = SseSideParser::new();
        let out = feed_all(&mut p, b"data: {\"tail\":true}\n");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "{\"tail\":true}");
    }

    #[test]
    fn empty_lines_without_data_yield_nothing() {
        let mut p = SseSideParser::new();
        assert!(feed_all(&mut p, b"\n\n\n: c\n\n").is_empty());
    }
}
