//! 驱动层统一契约(BP §5)。
//!
//! 驱动是**纯技术适配**:将统一请求转换为服务商方言、发起上游 HTTP 调用、
//! 解析响应为统一格式。不包含任何计费、日志、权限等业务逻辑(BP §5 首段)。
//! 驱动实例**无状态**:不持有任何凭据/接入点(CHANNEL_V1 D2),凭据由网关
//! 渠道层解密后经 [`ChannelCredential`] 按次传入,生命周期仅限单次调用。
//! 注册表不在本 crate:由网关 `router::DriverRegistry` 持有,仅 ModelInvoker 可达
//! (BP §6.2 "注册表仅供 ModelInvoker 使用,不对外暴露")。

use async_trait::async_trait;
pub mod facade;
pub mod fault;
pub mod proxy;
pub mod rectify;
pub mod sse;
pub mod wire;

use crate::wire::{
    ImagesGenerationRequest, PhysicalModel, SpeechRequest, SpeechResponse, StreamHandle,
    UnifiedEmbeddingsResponse, UnifiedImagesResponse, UnifiedRequest, UnifiedResponse,
    VideoContent, VideoCreateRequest, VideoTask,
};

// ─── 厂商驱动自声明(RECTIFY_V3 D9:表单/协议/账号类型,底座零感知)──────────

/// 传输协议(wire 方言;serde 以 kebab-case 字符串与 DB/前端对齐)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Protocol {
    #[serde(rename = "openai-completions")]
    OpenAiCompletions,
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
    /// SELENIUM_V1 D8(R7,业主令⑦):Google Gemini API(generateContent 方言)。
    /// 入口面 = `/v1beta/models/{model}:generateContent`(`:streamGenerateContent`
    /// + `?alt=sse` 为流式);出口面 = 声明该协议的厂商腿。
    #[serde(rename = "gemini")]
    Gemini,
}

impl Protocol {
    /// wire 标识(与 serde rename 同源)
    pub fn as_str(&self) -> &'static str {
        match self {
            Protocol::OpenAiCompletions => "openai-completions",
            Protocol::OpenAiResponses => "openai-responses",
            Protocol::AnthropicMessages => "anthropic-messages",
            Protocol::Gemini => "gemini",
        }
    }

    /// ORION_V1 D2:wire 串 → 协议(与 serde rename 同源;空串/未知 = None,
    /// 兜底口径由调用方决定 —— 与 protocol_of 的空串兼容语义分层)。
    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "openai-completions" => Some(Protocol::OpenAiCompletions),
            "openai-responses" => Some(Protocol::OpenAiResponses),
            "anthropic-messages" => Some(Protocol::AnthropicMessages),
            "gemini" => Some(Protocol::Gemini),
            _ => None,
        }
    }
}

/// UNTRITRIUM 批3R(Q7/追加令②)+ WO-155 D5:出站操作轴 —— 同协议不同操作的
/// 脚手架不同(completions 家族下 chat/images/embeddings/videos 四分)。
/// videos 仅 completions 家族可达(其余协议恒 Chat 语义)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressOp {
    Chat,
    Images,
    Embeddings,
    /// WO-155 D5/T4:视频任务(异步:建单/查询/取内容三腿)。
    Video,
    /// 标准 OpenAI Audio Speech(`POST {base}/audio/speech`)。
    Speech,
    /// RHENIUM_V1 T4.1:音频转写(multipart 原样中继)。
    Transcription,
    /// RHENIUM_V1 T4.1:音频翻译(multipart 原样中继)。
    Translation,
    /// RHENIUM_V1 T4.1:重排(JSON 原样中继)。
    Rerank,
    /// RHENIUM_V1 T4.1:图像编辑(multipart 原样中继)。
    ImageEdit,
}

/// UNTRITRIUM 批3R(Q7/追加令②):出站脚手架路径**单源** —— URL path 尾段
/// 唯一定义处。协议 crate 的 `endpoint()` 拼接与网关记录侧(调用日志出站端点)
/// 同用本函数,禁第二份字面量(VELUM_V1 D3「唯一拼接位」的路径半区)。
/// `physical_model` 仅 Gemini 臂消费(REST 路径含模型名);gemini 出口现网
/// 零厂商声明(SELENIUM D8 如实登记),分支为方言契约预留。
pub fn egress_scaffold_path(
    protocol: Protocol,
    op: EgressOp,
    physical_model: &str,
    stream: bool,
) -> String {
    match (protocol, op) {
        (Protocol::OpenAiCompletions, EgressOp::Chat) => "chat/completions".into(),
        (Protocol::OpenAiCompletions, EgressOp::Images) => "images/generations".into(),
        (Protocol::OpenAiCompletions, EgressOp::Embeddings) => "embeddings".into(),
        (Protocol::OpenAiCompletions, EgressOp::Video) => "videos".into(),
        (Protocol::OpenAiCompletions, EgressOp::Speech) => "audio/speech".into(),
        (Protocol::OpenAiCompletions, EgressOp::Transcription) => "audio/transcriptions".into(),
        (Protocol::OpenAiCompletions, EgressOp::Translation) => "audio/translations".into(),
        (Protocol::OpenAiCompletions, EgressOp::Rerank) => "rerank".into(),
        (Protocol::OpenAiCompletions, EgressOp::ImageEdit) => "images/edits".into(),
        (Protocol::OpenAiResponses, _) => "responses".into(),
        (Protocol::AnthropicMessages, _) => "v1/messages".into(),
        (Protocol::Gemini, _) => format!(
            "v1beta/models/{physical_model}:{}",
            if stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            }
        ),
    }
}

/// 账号形态:驱动声明自己支持哪些接入方式(manifest 展示 + 前端表单提示)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AccountKind {
    /// 标准 API Key(必填凭据)
    #[serde(rename = "key")]
    Key,
    /// 匿名可访问(如 OpenCode Zen:不填 Key 自动 `Bearer public`)
    #[serde(rename = "anonymous")]
    Anonymous,
    /// RADON_V1 D1(令①/INV-RD-02):账号 + 密码(HTTP Basic 类上游;
    /// TokenParty `custom` 驱动先例)。凭据写路径按两字段拆存,
    /// 调用期由驱动装配 `Authorization: Basic …`。
    #[serde(rename = "account_password")]
    AccountPassword,
}

/// COPERNICIUM_V1 S02(G1-T1,WO-111 令⑥):驱动**标签闭集** —— 四值多标签
/// (单驱动可同时持多标签,判例:AMD = 开放+公益)。「开放/私有」回答访问面
/// (证据源 = 能力矩阵 §2 表 A 开放/私有列)、「匿名」回答免凭据面(同表匿名
/// 列)、「公益」回答公益属性(业主令⑥例举:amd/bilibili/nvidia,闭集可经
/// 改判扩)。与 [`AccountKind`]/[`CredentialAcquisition`] 正交:标签是**呈现
/// 元数据**,禁影响配置/路由/计费行为(令⑦正交律,机判 = invariants V 臂)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverTag {
    /// 开放:仅提供服务,不限定特定客户端(如 B.AI/SenseNova/AMD)
    Open,
    /// 私有:通常只能在特定客户端中使用(如 Qoder/WorkBuddy/ZCode)
    Private,
    /// 匿名:支持匿名调用模型(如 OpenCode/Kilo)
    Anonymous,
    /// 公益:具有公益属性(业主令⑥例举:AMD/bilibili/NVIDIA NIM)
    PublicWelfare,
}

impl DriverTag {
    /// wire 标识(与 serde rename 同源;矩阵词面/门禁 mjs 对账同用此闭集)。
    pub fn as_str(self) -> &'static str {
        match self {
            DriverTag::Open => "open",
            DriverTag::Private => "private",
            DriverTag::Anonymous => "anonymous",
            DriverTag::PublicWelfare => "public_welfare",
        }
    }
}

/// MOLYBDENUM_V1 D9(V-MB1):凭据**获取形态**声明 —— 与 [`AccountKind`](上游账号类型)正交:
/// 本声明回答「凭据从哪来」,呈现层据此逐个渲染方法入口(无一等/次等之分),
/// 写路径据此拒绝未声明方法的手贴凭据(`credential_kind_not_allowed`)。
/// **方法集**语义(KRYPTON 期单值枚举的升级):一个厂商可同时支持多方法
/// (qoder = Token 粘贴 + 设备码 OAuth;cline 同构),单值装不下事实。
/// * `ApiKey` = 长期密钥粘贴(标准上游 API Key);
/// * `Token`  = 令牌粘贴(获取后的 pt-/clp_/JWT 类,同 `key_cipher` 存储轨,
///   区别只在呈现语义;底座调用路径零感知);
/// * `OAuth`  = 仅经上游 OAuth/扫码铸造(凭据行可携 `oauth_meta` 身份材料)。
///
/// **底座调用路径零感知**(凭据池读取与出站装配对各形态同径)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialAcquisition {
    /// 手贴 API Key(缺省)
    #[default]
    ApiKey,
    /// 手贴令牌(已获取的访问令牌;与 ApiKey 同存储轨)
    Token,
    /// 仅经上游 OAuth / 扫码铸造
    ///
    /// ⚠ `rename` 是**线协议契约**的一部分:`#[serde(rename_all = "snake_case")]`
    /// 会把 `OAuth` 逐字拼成 `o_auth`,而前端契约(与 KRYPTON D4 的声明注释)都是
    /// `"oauth"` —— 首版即因此静默失配:`oauthOnly` 恒 false、workbuddy 的手贴面
    /// **从未真正隐藏**(MOLYBDENUM_V1 D9 以 `/admin/vendors` 端到端断言照出)。
    #[serde(rename = "oauth")]
    OAuth,
    /// COPPER_V1 D1:设备码授权流(RFC 8628)—— 无浏览器回跳,底座轮询 token 端点。
    /// 同 `OAuth` 一样**禁手贴凭据**(`is_paste()` = false)。
    ///
    /// ⚠ 与 `OAuth` 同型陷阱:缺省 snake_case 会拼成 `o_auth_device_code` ⇒ 显式 rename。
    #[serde(rename = "oauth_device_code")]
    OAuthDeviceCode,
    /// COPPER_V1 D1:二维码扫码授权流(本地出码 + 长轮询)。
    #[serde(rename = "oauth_qr")]
    OAuthQr,
    /// COPPER_V1 D1:短信验证码授权流(两步:发码 → 提交码)。
    #[serde(rename = "oauth_sms")]
    OAuthSms,
    /// NIHONIUM_V1 D2(WO-112 令①②,Q-1 拍板):直回令牌授权流 —— 上游授权后
    /// 回跳 URL **直接携令牌参数**(`refreshToken` 等)而非 `?code=`;落地腿 =
    /// 用户/管理员把回跳 URL 或裸令牌粘贴进 `complete` 通道(手动复制完整 URL
    /// 回原地址键入)。与在途流型 [`UpstreamFlowKind` 流值 `direct_token`]
    /// (MEITNERIUM_V1 D1,宿主历史的 OAuth 流迁移)一一对应;trae 先例
    /// (`trae/src/oauth.rs` `flows()=[DirectToken]`)。铸造档(禁手贴凭据,
    /// `is_paste()` = false;铸造落库 `auth_method` 恒为泛词 `oauth`)。
    ///
    /// ⚠ 与 `OAuth` 同型陷阱:缺省 snake_case 会拼成 `o_auth_direct_token` ⇒ 显式 rename。
    #[serde(rename = "oauth_direct_token")]
    OAuthDirectToken,
    /// COPPER_V1 D1:验证码闸门(如阿里云滑块)—— 领取/兑换腿需人机验证通过。
    #[serde(rename = "captcha_gated")]
    CaptchaGated,
    /// RADON_V1 D1(令①/INV-RD-02):账号 + 密码(HTTP Basic)。与 `ApiKey`
    /// 同属手贴类;与 [`AccountKind::AccountPassword`] 配套声明。
    #[serde(rename = "account_password")]
    AccountPassword,
    /// MENDELEVIUM_V1 D3(令④):手贴 Cookie 串(浏览器会话凭证;多行,
    /// 不做 trim 语义改写的秘密材料)。与 `ApiKey` 同属手贴类、同存储轨
    /// (`key_cipher` 单密文槽) —— 业主「Key/OAuth/Cookie/QR 每一种都是一等公民」。
    #[serde(rename = "cookie")]
    Cookie,
}

/// COPPER_V1 D1(不变量 V319):凭证获取模式**闭集**(获取路径全集)。
///
/// RADON_V1 D1 扩面:`account_password` 加入闭集(TokenParty `custom` 驱动
/// 先例)。**MENDELEVIUM_V1 D3(令④)再扩**:`cookie`(八类;与 ApiKey 同手贴/
/// 同密文槽)。**NIHONIUM_V1 D2(WO-112 令①②,Q-1 拍板)再扩**:
/// `oauth_direct_token`(九→十;直回令牌授权流,trae 先例,与在途流型
/// `direct_token` 一一对应)。这是「凭据从哪来」的**全部**合法答案。
pub const CREDENTIAL_ACQUISITION_KINDS: [&str; 10] = [
    "api_key",
    "token",
    "account_password",
    "oauth_authorization_code",
    "oauth_device_code",
    "oauth_qr",
    "oauth_sms",
    "oauth_direct_token",
    "captcha_gated",
    "cookie",
];

impl CredentialAcquisition {
    /// 手贴类方法(走「手贴凭据」写路径与录入面);OAuth 族与验证码闸门走铸造腿。
    pub fn is_paste(self) -> bool {
        matches!(
            self,
            Self::ApiKey | Self::Token | Self::AccountPassword | Self::Cookie
        )
    }

    /// COPPER_V1 D1:本声明归属的**闭集类名**(⇄ [`CREDENTIAL_ACQUISITION_KINDS`])。
    /// 呈现层与写路径据此分派,禁按厂商名猜。
    pub fn kind(self) -> &'static str {
        match self {
            // DUBNIUM_V1 D9(令⑭):Token 拆独立 wire 串 —— 「API Key」词面对
            // 无公开 API 开放平台的产品(raccoon)是错误认知载体;前端词面单源
            // pasteKindLabel 已有 'token' 分支,契约收窄零消费破坏(kind() 唯一
            // 消费 = DTO 呈现位,存储轨/AAD 零关联)。
            Self::ApiKey => "api_key",
            Self::Token => "token",
            Self::OAuth => "oauth_authorization_code",
            Self::OAuthDeviceCode => "oauth_device_code",
            Self::OAuthQr => "oauth_qr",
            Self::OAuthSms => "oauth_sms",
            Self::OAuthDirectToken => "oauth_direct_token",
            Self::CaptchaGated => "captcha_gated",
            Self::AccountPassword => "account_password",
            Self::Cookie => "cookie",
        }
    }

    /// COPPER_V1 D1:是否经上游授权流铸造(非手贴)。底座据此选交互分支。
    pub fn is_minted(self) -> bool {
        !self.is_paste()
    }
}

/// NIHONIUM_V1 D8(WO-112 审计 A1/A2 防复发):**声明 ⇄ 流型一致性**判据。
///
/// 词面漂移的真实事故形态(qoder 裸 `OAuth` 实为设备码流 / trae 裸 `OAuth`
/// 实为直回令牌流):manifest 声明一个获取形态,而 `UpstreamOAuthProvider::flows()`
/// 给的是另一种 —— DTO 词面与交互分派两套事实源。本函数把两套判据折成
/// 机械等值;契约测试(tests/contract.rs)逐家调用,违例即红。
///
/// 判据(双向):
/// * 每个 OAuth 族声明值 ⇒ 对应流型必须在 `flows()` 中;
/// * 每个 `flows()` 流型 ⇒ 对应 OAuth 族声明值必须在 manifest 中;
/// * 非 OAuth 族声明(ApiKey/Token/AccountPassword/Cookie)与 CaptchaGated
///   只作修饰位,不产生流型要求。
///
/// 返回违例清单(空 = 一致)。
pub fn credential_acquisition_flow_mismatches(
    acquisition: &[CredentialAcquisition],
    flows: &[UpstreamFlowKind],
) -> Vec<String> {
    let expected_flow = |a: CredentialAcquisition| -> Option<UpstreamFlowKind> {
        match a {
            CredentialAcquisition::OAuth => Some(UpstreamFlowKind::AuthorizationCode),
            CredentialAcquisition::OAuthDeviceCode => Some(UpstreamFlowKind::DeviceCode),
            CredentialAcquisition::OAuthQr => Some(UpstreamFlowKind::Qr),
            CredentialAcquisition::OAuthSms => Some(UpstreamFlowKind::Sms),
            CredentialAcquisition::OAuthDirectToken => Some(UpstreamFlowKind::DirectToken),
            _ => None,
        }
    };
    let expected_acq = |f: UpstreamFlowKind| -> CredentialAcquisition {
        match f {
            UpstreamFlowKind::AuthorizationCode => CredentialAcquisition::OAuth,
            UpstreamFlowKind::DeviceCode => CredentialAcquisition::OAuthDeviceCode,
            UpstreamFlowKind::Qr => CredentialAcquisition::OAuthQr,
            UpstreamFlowKind::Sms => CredentialAcquisition::OAuthSms,
            UpstreamFlowKind::DirectToken => CredentialAcquisition::OAuthDirectToken,
        }
    };
    let mut out = Vec::new();
    for a in acquisition.iter().copied() {
        if let Some(flow) = expected_flow(a) {
            if !flows.contains(&flow) {
                out.push(format!(
                    "声明 `{}` 要求流型 `{}` 在 flows() 中,实为 [{}]",
                    a.kind(),
                    flow.as_str(),
                    flows
                        .iter()
                        .map(|f| f.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                ));
            }
        }
    }
    for f in flows.iter().copied() {
        let wanted = expected_acq(f);
        if !acquisition.contains(&wanted) {
            out.push(format!(
                "流型 `{}` 要求声明 `{}`,manifest 未声明",
                f.as_str(),
                wanted.kind()
            ));
        }
    }
    out
}

/// 表单控件类型(前端据 FieldKind 泛化渲染;底座不感知具体驱动字段语义)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Password,
    Number,
    Switch,
    Select,
    /// 多选(MultiSelect;如 custom 的协议组合)
    MultiSelect,
}

/// 驱动表单字段声明(RECTIFY_V3 D15;AURORA_V1 D2 v2):`GET /admin/vendors`
/// 原样下发,前端渲染为渠道"驱动参数"表单,答案收敛进 宿主渠道配置 JSON
/// JSON。**声明序 = 展示序**——底座与前端禁重排(驱动按重要程度/类型自排序)。
#[derive(Debug, Clone, serde::Serialize)]
pub struct FieldSpec {
    /// vendor_config 内的键名(manifest 全局唯一)
    pub key: &'static str,
    /// 展示名(i18n 由前端按 label 直显)
    pub label: &'static str,
    pub kind: FieldKind,
    pub required: bool,
    /// 默认值(None = 无默认;const 安全用 &str,前端按字段 kind 解析)
    pub default: Option<&'static str>,
    /// Select/MultiSelect 的选项 `(value, label)`
    #[serde(default)]
    pub options: &'static [(&'static str, &'static str)],
    pub placeholder: Option<&'static str>,
    /// 帮助文案
    pub help: Option<&'static str>,
    /// AURORA_V1 D2:分组标签(按重要程度/类型组织,如「接入方式」/「认证」/
    /// 「高级」;None = 归入无标题默认分区)。同 section 的字段 contiguous
    /// 渲染为一个分区,分区顺序 = 声明序中该组首字段出现序。
    #[serde(default)]
    pub section: Option<&'static str>,
    /// AURORA_V1 D2:多选一组(如认证方式二选一)—— 同组字段互斥呈现,
    /// vendor_config 至多一个成员有值;组内任一成员 required → 必须恰选其一。
    #[serde(default)]
    pub one_of_group: Option<&'static str>,
}

impl FieldSpec {
    /// 最小字段声明(其余缺省;链式补充,降低六厂商 const 样板)。
    pub const fn new(
        key: &'static str,
        label: &'static str,
        kind: FieldKind,
        required: bool,
    ) -> Self {
        Self {
            key,
            label,
            kind,
            required,
            default: None,
            options: &[],
            placeholder: None,
            help: None,
            section: None,
            one_of_group: None,
        }
    }

    pub const fn default_value(mut self, v: &'static str) -> Self {
        self.default = Some(v);
        self
    }

    pub const fn options(mut self, opts: &'static [(&'static str, &'static str)]) -> Self {
        self.options = opts;
        self
    }

    pub const fn placeholder(mut self, v: &'static str) -> Self {
        self.placeholder = Some(v);
        self
    }

    pub const fn help(mut self, v: &'static str) -> Self {
        self.help = Some(v);
        self
    }

    pub const fn section(mut self, s: &'static str) -> Self {
        self.section = Some(s);
        self
    }

    pub const fn one_of(mut self, g: &'static str) -> Self {
        self.one_of_group = Some(g);
        self
    }
}

/// CRAFT_V1 D1:内置厂商接入点模板(manifest 静态声明;底座据其机械种入
/// channel_endpoints,零厂商名感知)。
#[derive(Debug, Clone, serde::Serialize)]
pub struct BuiltinEndpointSpec {
    /// 内置 Base URL(种入后管理端仅可启停,不可改/删 —— CRAFT_V1 D2)。
    ///
    /// FOUNDRY_V1 D5:该字段**同时承载 URL 模板** —— 含 `{field}` 占位时,
    /// 底座种入接入点前从渠道 `vendor_config` 取同名字段值替换(如 Cloudflare
    /// `.../accounts/{account_id}/...`);无占位 = 字面量原样,与历史行为逐字节
    /// 等价(反向不变有测试)。占位机制与通用 `transport.baseUrl` 形态同构
    /// (单字段承载模板,零冗余声明)。
    pub url: &'static str,
    /// 该接入点服务的出口协议(NULL 语义 = 不限;种入时落 JSON 数组)
    pub protocols: &'static [Protocol],
    /// 种入时的启用状态(B.AI 首条默认停用先例)
    pub enabled_by_default: bool,
    /// 账号类型限定(opencode zen/go 先例;None = 恒适用)
    pub only_account_kind: Option<&'static str>,
}

impl BuiltinEndpointSpec {
    /// FOUNDRY_V1 D5:接入点 URL 模板解析 —— `{field}` 占位取自 `vendor_config`
    /// 的字符串值;无占位 = 字面量原样(与历史行为逐字节等价)。占位缺值保留
    /// 原样(可视故障,调用期上游错误透传兜底;正常路径由 form_schema 必填字段
    /// 防缺值)。底座三处种入点(创建/更新重建/启动对齐)统一经此单源。
    pub fn resolved_url(&self, vendor_config: &serde_json::Value) -> String {
        resolve_url_template(self.url, vendor_config)
    }
}

/// FOUNDRY_V1 D5:URL 模板解析纯函数(`{field}` 占位 → vendor_config 字符串值)。
/// 无占位短路返回(零分配路径);未知/非字符串占位原样保留。
pub fn resolve_url_template(template: &str, vendor_config: &serde_json::Value) -> String {
    if !template.contains('{') {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                let field = &after[..end];
                match vendor_config.get(field).and_then(serde_json::Value::as_str) {
                    Some(val) => out.push_str(val),
                    None => {
                        out.push('{');
                        out.push_str(field);
                        out.push('}');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// FORGE_V1 D2:厂商恒发头的动态取值源(声明式;底座逐请求展开)。
/// `SortableId` = 26 位可排序标识(12 hex 毫秒时间 + 14 base62 随机,
/// 形态与可排序性同构于 OpenCode 客户端标识;`descending` = 48 位时间值
/// 位反转,字典序倒排)。底座不感知任何前缀/取值语义 —— 前缀由驱动声明。
///
/// THULIUM_V1 D4:`Mirror` = 取同厂商另一恒发头的**当次值**(上游客户端
/// 多个指纹头同值的先例:OpenCode v1.19.0 `x-opencode-session-id` 与
/// `x-opencode-session` 同为 `input.sessionID`)。纯函数 `expand()` 无
/// 请求上下文 ⇒ Mirror 在 `expand()` 恒为空串,**真实解析在
/// `DriverManifest::prepare_credential` 第二遍**(非 Mirror 头落表后按名取)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeaderSource {
    /// 固定字面量(驱动声明值)
    Constant { value: &'static str },
    /// 每请求生成的可排序标识(前缀 + 26 位;同请求多次展开各自独立)
    SortableId {
        prefix: &'static str,
        descending: bool,
    },
    /// 镜像另一恒发头的当次值(`of` = 被镜像头名;解析见 `prepare_credential`)
    Mirror { of: &'static str },
}

impl HeaderSource {
    /// 展开为当次请求的头值(纯函数,零共享状态 —— C9 不变量)。
    /// `Mirror` 无上下文 ⇒ 恒空串(真实值由 `prepare_credential` 二遍解析)。
    pub fn expand(&self) -> String {
        match self {
            HeaderSource::Constant { value } => (*value).to_string(),
            HeaderSource::SortableId { prefix, descending } => sortable_id(prefix, *descending),
            HeaderSource::Mirror { .. } => String::new(),
        }
    }
}

/// FORGE_V1 D2:厂商恒发出站头(匿名/带 Key 均发;声明 = 实现)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct OutboundHeaderSpec {
    pub name: &'static str,
    pub source: HeaderSource,
}

/// FORGE_V1 D2:厂商内嵌签名材料的声明形态(内置签名先例;密钥为上游
/// 公开客户端常量,存在即公开 —— CERASUS_V1 D3-rev)。const 可构造,
/// 底座装配期转换为运行时 [`HmacRequestSigning`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct EmbeddedSigningSpec {
    pub client_id: &'static str,
    pub signed_path: &'static str,
    pub client_id_header: &'static str,
    pub timestamp_header: &'static str,
    pub signature_header: &'static str,
}

impl From<&EmbeddedSigningSpec> for HmacRequestSigning {
    fn from(s: &EmbeddedSigningSpec) -> Self {
        HmacRequestSigning {
            client_id: s.client_id.to_string(),
            signed_path: s.signed_path,
            client_id_header: s.client_id_header,
            timestamp_header: s.timestamp_header,
            signature_header: s.signature_header,
        }
    }
}

/// FORGE_V1 D2:厂商内嵌凭据(无条件覆写 api_key;签名规格随行)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct EmbeddedCredentialSpec {
    pub api_key: &'static str,
    /// FOUNDRY D2:签名规格泛化(Hmac 通用档 ‖ Custom 厂商机)。序列化走
    /// `signing_serde` 投影 —— Custom 只报档位名,函数指针与厂商常量零外发
    /// (Hmac 档线上形态与 CERASUS 期逐字节一致)。
    #[serde(default, serialize_with = "signing_serde::serialize")]
    pub signing: Option<SigningSpec>,
}

/// FOUNDRY_V1 D2(不变量 V13 扩面):请求签名形态 = 泛化枚举。
///
/// - [`SigningSpec::Hmac`] = CERASUS 通用 HMAC 档(数据驱动,零厂商拼写);
/// - [`SigningSpec::Custom`] = **厂商自定义签名机**(COSY 类:body 加密/重编码 +
///   动态头集)。声明侧只携带 `static` 常量上下文,计算函数指针指向**厂商
///   crate 的纯函数** —— 底座与协议层零厂商名感知(FND-5),crypto 与 reqwest
///   亦不入公共底层(C9/C10/依赖纪律)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningSpec {
    /// CERASUS_V1:请求级 HMAC-SHA256 签名(三头)
    Hmac(EmbeddedSigningSpec),
    /// FOUNDRY_V1:厂商自定义签名机(ctx = 厂商声明常量;signer = 厂商纯函数)
    Custom(CustomSigningCtx),
    /// COPPER_V1 D2:华为云 **SDK-HMAC-SHA256**(AK/SK + 可选 SecurityToken)。
    HuaweiSdkHmacSha256(HuaweiSdkSigning),
    /// COPPER_V1 D2:**HMAC-SHA1** account 腿(`Authorization: account {ak}:{sig}`)。
    AccountHmacSha1(AccountHmacSigning),
}

/// COPPER_V1 D2:华为云 SDK-HMAC-SHA256 规格(CodeArts 先例)。
///
/// 密钥材料(AK/SK/SecurityToken)**不复制进规格**,按声明键名从凭据
/// `vendor_config` 读取 —— 该 JSON 在底座装配期已把凭据行 `oauth_meta` 并入
/// (invoker `with_oauth_meta`),故 OAuth 铸造行的 STS 三元组与手贴行同径可达。
/// 与 [`HmacRequestSigning`] 同律:零厂商拼写进底座,头名与键名全部声明到达。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HuaweiSdkSigning {
    /// vendor_config 中 Access Key 的键名
    pub ak_field: &'static str,
    /// vendor_config 中 Secret Key 的键名
    pub sk_field: &'static str,
    /// vendor_config 中 SecurityToken 的键名(None = 无 STS,不发该头)
    pub sts_field: Option<&'static str>,
    /// **参与签名**的附加头 `(头名, vendor_config 键名)`(如 CodeArts `maas_type`)。
    /// 这些头必须与签名**同批**重发(签名覆盖其值)。
    pub extra_signed_headers: &'static [(&'static str, &'static str)],
}

/// COPPER_V1 D2:HMAC-SHA1 account 腿规格(Loomy CAccount 先例)。
///
/// 规范串九段 `\n` 连接、末两段恒空(串以 `\n\n` 收尾),签名 base64。
/// 与华为档同:密钥按声明键名从 `vendor_config` 读取。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountHmacSigning {
    /// vendor_config 中 Access Key Id 的键名
    pub ak_field: &'static str,
    /// vendor_config 中 Access Key Secret 的键名
    pub sk_field: &'static str,
    /// `Authorization` 方案词(如 `account`)
    pub scheme: &'static str,
}

/// FOUNDRY D2:厂商签名机函数指针形态单源(签名机契约见 [`CustomSigningCtx`])。
/// 实现职责:可**改写上行字节**(加密/重编码)、产出签名头集、按声明改 URL 后缀
/// (`SignedOutbound.body / auth / endpoint_suffix`)。
/// 零共享状态(C9)、零 reqwest(C10)、零底座/协议层厂商名(FND-5)。
pub type CustomSignerFn = fn(
    context: &'static (dyn std::any::Any + Send + Sync),
    credential: &ChannelCredential,
    method: &str,
    url: &str,
    query: &str,
    body: Vec<u8>,
) -> Result<SignedOutbound, DriverError>;

/// FOUNDRY D2:自定义签名机上下文 —— `static` 声明常量 + 厂商 crate 纯函数指针。
#[derive(Clone, Copy)]
pub struct CustomSigningCtx {
    /// 厂商声明常量(RSA 公钥 / 客户端指纹 / 字母表等),由 manifest 静态装配。
    /// `Any` 形态 ⇒ 厂商机 `downcast_ref` 取回自己的强类型常量,而底座与协议层
    /// **永不知其类型**(FND-5 结构性零厂商名);`Send + Sync + 'static` 满足
    /// 跨任务调用与凭据 `Clone`。
    pub context: &'static (dyn std::any::Any + Send + Sync),
    /// 厂商纯函数(指向 vendor crate;`context` 回传声明常量)。
    pub signer: CustomSignerFn,
}

impl std::fmt::Debug for CustomSigningCtx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomSigningCtx")
    }
}

impl PartialEq for CustomSigningCtx {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.context as *const _, other.context as *const _)
            && (self.signer as usize) == (other.signer as usize)
    }
}
impl Eq for CustomSigningCtx {}

/// FOUNDRY D2:manifest 序列化视图(`GET /admin/vendors` 只发**档位**,函数指针
/// 与密钥材料零外泄 —— Custom 只报 "custom",Hmac 报既有声明规格)。
pub mod signing_serde {
    use super::SigningSpec;

    pub fn serialize<S: serde::Serializer>(
        spec: &Option<SigningSpec>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let view = match spec {
            None => None,
            Some(SigningSpec::Hmac(h)) => Some(serde_json::json!({
                "kind": "hmac",
                "client_id": h.client_id,
                "signed_path": h.signed_path,
                "client_id_header": h.client_id_header,
                "timestamp_header": h.timestamp_header,
                "signature_header": h.signature_header,
            })),
            Some(SigningSpec::Custom(_)) => Some(serde_json::json!({ "kind": "custom" })),
            Some(SigningSpec::HuaweiSdkHmacSha256(h)) => Some(serde_json::json!({
                "kind": "huawei_sdk_hmac_sha256",
                "ak_field": h.ak_field,
                "sk_field": h.sk_field,
                "sts_field": h.sts_field,
                "extra_signed_headers": h
                    .extra_signed_headers
                    .iter()
                    .map(|(n, f)| serde_json::json!({ "header": n, "field": f }))
                    .collect::<Vec<_>>(),
            })),
            Some(SigningSpec::AccountHmacSha1(a)) => Some(serde_json::json!({
                "kind": "account_hmac_sha1",
                "ak_field": a.ak_field,
                "sk_field": a.sk_field,
                "scheme": a.scheme,
            })),
        };
        serde::Serialize::serialize(&view, s)
    }
}

impl SigningSpec {
    /// 规格档位名(序列化与审计共用;零函数指针外泄)。
    pub fn kind(&self) -> &'static str {
        match self {
            SigningSpec::Hmac(_) => "hmac",
            SigningSpec::Custom(_) => "custom",
            SigningSpec::HuaweiSdkHmacSha256(_) => "huawei_sdk_hmac_sha256",
            SigningSpec::AccountHmacSha1(_) => "account_hmac_sha1",
        }
    }
}

/// FORGE_V1 D2/D3;MEITNERIUM_V1 D3(TG03 三策略收口):渠道 User-Agent 的
/// 厂商声明策略 —— 三类合法策略逐驱动显式选择:
/// * 「上游原生/自定义」= [`UserAgentPolicy::Driver`](内置/自定义 UA)与
///   [`UserAgentPolicy::Locked`](私有客户端锁定);
/// * 「用户透传」= [`UserAgentPolicy::Passthrough`](入站客户端 UA 透传上游);
/// * 「网关默认」= Driver 档兜底链末端(bootstrap 全局默认 UA)。
///
/// MEITNERIUM_V1 D3 退役:`RequiredFull`(零使用,写路径已随 FERRUM_V1 D3
/// 拆除,`is_full_user_agent` 校验链无挂载点)与 `Optional`(语义与 Driver
/// 三级链重合,内置 UA 死值反成声明漂移;六家声明改挂 Driver)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UserAgentPolicy {
    /// 「上游原生/自定义」:渠道 UA > 内置 UA(BuiltinSpec.user_agent)>
    /// 全局默认(bootstrap 全局 UA);内置 UA 空 = 网关默认直达。
    Driver,
    /// 厂商指纹锁定:UA 恒为声明值,渠道/透传改写一律无效(运行期覆写)
    Locked { value: &'static str },
    /// 「用户透传」:装配方把入站客户端 UA 预填进 `cred.user_agent`(经
    /// 出站 sanitize 守卫);空 ⇒ 按 Driver 链兜底(内置 > 全局默认)。
    /// 公有提供商可选;私有提供商(§B1-5)禁挂此档(客户端头永不转发)。
    Passthrough,
}

/// UNTRIOCTIUM_V1 T1(WO-136 令⑦):UA **策略四值闭集** —— 实例/渠道可选的
/// 策略面(与 [`UserAgentPolicy`] 的驱动指纹立场正交:后者是驱动单值声明,
/// 前者是声明**派生**的支持集,不新增逐家声明字段防漂移复发)。
/// 派生单点 = [`DriverManifest::supported_ua_strategies`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UaStrategy {
    /// ① 内置 UA(驱动声明值;`Locked` 恒此 —— `WebReverse`/`AgentReverse` 唯一支持档;openapi 不再提供)。
    BuiltIn,
    /// ② 透传(入站客户端 UA;公有商专用,契约 §B1-5)。
    Passthrough,
    /// ③ 使用 Hermes Core 的 UA(网关全局默认;openapi 的**缺省档**,W9)。
    GatewayDefault,
    /// ④ 自定义 UA(渠道 `user_agent` 列;openapi 三档之一)。
    Custom,
}

/// 策略支持集静态片(派生只读,零运行期构造)。
///
/// 2026-12-12 业主令③:openapi 驱动在**声明了内置 UA**时增加 `built_in` 档,
/// 与 Hermes-Core 网关 UA、自定义 UA 并列;未声明内置 UA 的驱动不提供该档
/// (避免与网关缺省重复)。`Locked` 仍唯一档 = 内置 UA(前端置灰)。
const UA_BUILTIN_ONLY: [UaStrategy; 1] = [UaStrategy::BuiltIn];
const UA_OPENAPI_WITH_BUILTIN: [UaStrategy; 4] = [
    UaStrategy::GatewayDefault,
    UaStrategy::BuiltIn,
    UaStrategy::Custom,
    UaStrategy::Passthrough,
];
const UA_OPENAPI: [UaStrategy; 3] = [
    UaStrategy::GatewayDefault,
    UaStrategy::Custom,
    UaStrategy::Passthrough,
];

impl UaStrategy {
    /// Stable snake_case wire value (DB / API / settings).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "built_in",
            Self::Passthrough => "passthrough",
            Self::GatewayDefault => "gateway_default",
            Self::Custom => "custom",
        }
    }

    /// Closed-set parse; unknown = None (write paths fail closed).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "built_in" => Some(Self::BuiltIn),
            "passthrough" => Some(Self::Passthrough),
            "gateway_default" => Some(Self::GatewayDefault),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

impl DriverManifest {
    /// 支持集(派生只读):
    /// * `Locked`(指纹恒覆写)⇒ 恰 `[BuiltIn]`;
    /// * openapi 且声明内置 UA ⇒ `[GatewayDefault, BuiltIn, Custom, Passthrough]`;
    /// * openapi 无内置 UA ⇒ `[GatewayDefault, Custom, Passthrough]`。
    pub fn supported_ua_strategies(&self) -> &'static [UaStrategy] {
        match self.user_agent_policy {
            UserAgentPolicy::Locked { .. } => &UA_BUILTIN_ONLY,
            _ if self.builtin_user_agent().is_some() => &UA_OPENAPI_WITH_BUILTIN,
            _ => &UA_OPENAPI,
        }
    }

    /// 缺省档单源 —— openapi 缺省 = Hermes-Core 网关 UA;`Locked` 缺省 = 内置 UA。
    pub fn default_ua_strategy(&self) -> UaStrategy {
        match self.user_agent_policy {
            UserAgentPolicy::Locked { .. } => UaStrategy::BuiltIn,
            _ => UaStrategy::GatewayDefault,
        }
    }

    /// 实例 UA 策略 → `ChannelCredential.user_agent` 初值(单源)。
    ///
    /// `BuiltIn` 返回空串，交由 [`Self::prepare_credential`] 补内置 UA；`Locked`
    /// 在 prepare 阶段恒覆写，本函数对 `built_in` 的返回值同样安全。
    /// 凭据校验链与调用链必须共用本函数（issue #15 根因）。
    pub fn resolve_instance_user_agent(
        &self,
        strategy: UaStrategy,
        channel_ua: &str,
        client_ua: &str,
    ) -> String {
        match strategy {
            UaStrategy::BuiltIn => String::new(),
            UaStrategy::GatewayDefault => crate::proxy::gateway_user_agent().to_string(),
            UaStrategy::Custom => channel_ua.to_string(),
            UaStrategy::Passthrough => {
                if matches!(self.user_agent_policy, UserAgentPolicy::Passthrough) {
                    client_ua.trim().to_string()
                } else {
                    String::new()
                }
            }
        }
    }
}

/// VANTAGE_V1 D3(REQ-03 / 不变量 V14「厂商客户端信封声明化」,业主拍板 V-1/V-2):
/// 厂商**出站请求体信封**的单条工具声明。实测证得 OpenCode Zen 免费档判据是
/// 「请求体携带具名工具集合(≥5 枚)+ `stream:true` + UA 形态 + `ses_`/`msg_`
/// 标识形态」四条件合取,而工具的 `description`/`parameters` **不参与判定**
/// (证据与复跑器:`docs/TASK_DOC_VANTAGE_V1.md` 附录 A /
/// `scripts/validation/opencode_gate.mjs`)⇒ 声明只需名称,零提示词搬运。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ClientToolSpec {
    pub name: &'static str,
}

/// VANTAGE D3:客户端名集合与调用方自带工具的关系。
/// - [`ToolMerge::FillMissing`] = 只增不改:同名工具保留**用户**定义,信封只补齐
///   缺失项 —— 网关不得覆盖调用方意图。
/// - [`ToolMerge::Force`] = 官方形状强制(UNQUADQUADIUM_V1 令⑦;匿名免费池专用):
///   上游按「官方客户端请求体形状」放行免费档(O-50 实测定案:形状是 429 判据
///   之一),调用方自带 tools/system/参数会使形状偏离官方而被闸拒绝 ⇒ 该档位下
///   信封**替换**而非补齐(准入优先于意图保留;仅限声明它的驱动生效)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolMerge {
    #[default]
    FillMissing,
    Force,
}

/// VANTAGE D3:厂商声明的客户端信封。语义 = 「该厂商的上游只对特定**请求体形状**
/// 放行」,故信封是渠道恒定属性,**与具体模型无关**(V-1:模型随时可能调整,
/// 禁任何 `vendor_model_id` 分支)。`force_stream` = 上游仅接受流式;此时
/// 非流式客户端由网关流式上行后**回聚**为官方非流式信封(D4),对客户端透明。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ClientEnvelope {
    pub tools: &'static [ClientToolSpec],
    pub force_stream: bool,
    pub tool_merge: ToolMerge,
    /// FRANCIUM_V1 D7(令⑦):出站 body 键序(空 = 保真客户端原序)。
    /// 只声明**已知官方键**;未列键按原相对序追加在尾,不丢字段。
    pub body_order: &'static [&'static str],
    /// THORIUM_V1 D11b(令⑬ 收口 T-thr-3):厂商声明式**默认 body 参数**
    /// (键, JSON 值串;const 友好)。语义 = FillMissing:客户端已显式携带的键
    /// **不覆盖**,缺失才注入(与 tool_merge FillMissing 同哲学 —— 网关不得覆写
    /// 用户意图)。先例 = bilibili `chat_template_kwargs.enable_thinking=false`
    /// (上游官方客户端恒注入;思考链会顶掉译文)。
    pub default_body: &'static [(&'static str, &'static str)],
    /// SEABORGIUM_V1 D11 / O-50(2026-11-03):厂商声明的**全量工具条目**原始
    /// JSON(OpenAI 方言 `{type:"function",function:{name,description,parameters}}`
    /// 数组;`include_str!` fixture,const 友好)。与 [`Self::tools`] 具名集
    /// **同名单声明**(一致性由驱动单测钉死);落地位 = [`Self::apply`] 按方言
    /// 转换(OpenAI 原样 / Anthropic 转 `input_schema`),FillMissing 语义不变。
    /// None = 合成最小条目(现行为,既有厂商零感知)。
    pub tools_raw: Option<&'static str>,
    /// SEABORGIUM_V1 D11 / O-50:厂商声明的**前置系统提示词**模板(官方 CLI
    /// agent harness 同形)。槽位 = `{{DATE}}`(本地 `%a %b %d %Y`)/
    /// `{{PLATFORM}}`(编译期 `darwin`/`linux`/`windows`)/`{{MODEL_NAME}}`/
    /// `{{MODEL_ID}}`(body `model`,display 名未贯通 invoke 路径时二者同值 =
    /// 已登记残差)。FillMissing 语义:请求已带 system 消息**不覆盖**(网关
    /// 不得改写用户意图);无 `messages` 键不注入。None = 零注入(既有厂商零感知)。
    pub system_prompt: Option<&'static str>,
}

impl ClientEnvelope {
    /// 合成占位工具条目的最小闭 schema。两方言共用同一值(V110:wire 合法下限单源)。
    ///
    /// 为什么必须有它:OpenAI function-calling 语义里 `parameters` 可省,但 strict 后端
    /// 直接拒收裸名条目(2026-09-29 实测 `space-bunny-free`/`big-pickle` → 400
    /// `invalid_request_error`,与 Anthropic 臂 `input_schema` 官方强制同构)。
    fn empty_schema() -> serde_json::Value {
        serde_json::json!({ "type": "object", "properties": {} })
    }

    /// OpenAI Chat Completions 方言落地:`tools` 为
    /// `{type:"function",function:{name,description?,parameters}}` 数组
    /// (`parameters` 非可选,见 [`Self::empty_schema`])。
    /// 返回 `stream` 是否被本信封改写(调用方要 false 而上游只收 true)。
    pub fn apply_openai(&self, body: &mut serde_json::Value, wants_stream: bool) -> bool {
        let changed = self.apply(body, wants_stream, true);
        if !self.body_order.is_empty() {
            if let Some(obj) = body.as_object_mut() {
                let mut ordered = serde_json::Map::new();
                for key in self.body_order {
                    if let Some(v) = obj.remove(*key) {
                        ordered.insert((*key).to_string(), v);
                    }
                }
                for (k, v) in std::mem::take(obj) {
                    ordered.insert(k, v);
                }
                *obj = ordered;
            }
        }
        changed
    }

    /// Anthropic Messages 方言落地:`tools` 为 `{name, description, input_schema}`
    /// 数组,且**必须**含 `input_schema`(官方 schema 强制);缺失即补空对象。
    pub fn apply_anthropic(&self, body: &mut serde_json::Value, wants_stream: bool) -> bool {
        self.apply(body, wants_stream, false)
    }

    /// 双方言共用落地位。`wrap = true` → 工具项套 function 壳(OpenAI 形态);
    /// false → 平铺(Anthropic 形态,input_schema 兜底)。
    fn apply(&self, body: &mut serde_json::Value, wants_stream: bool, wrap: bool) -> bool {
        let Some(obj) = body.as_object_mut() else {
            return false;
        };
        // 0. SEABORGIUM D11/O-50:前置系统提示词(FillMissing —— 请求已带
        //    system 不覆盖;Force —— 官方模板替换;模板槽位渲染见 `render_system_prompt`)
        if let Some(tpl) = self.system_prompt {
            Self::inject_system_prompt(obj, tpl, self.tool_merge == ToolMerge::Force);
        }
        // 1. 具名工具集合(按 ToolMerge 档位;`tools_raw` 全量形态优先)
        if !self.tools.is_empty() {
            let arr = obj
                .entry("tools")
                .or_insert_with(|| serde_json::Value::Array(Vec::new()));
            if !arr.is_array() {
                *arr = serde_json::Value::Array(Vec::new());
            }
            let existing: Vec<String> = arr
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|t| {
                            t.get("name")
                                .or_else(|| t.get("function").and_then(|f| f.get("name")))
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            // 全量条目单次解析(坏声明 = 驱动声明面单测职责,运行期静默回落)
            let full: Option<Vec<serde_json::Value>> = self
                .tools_raw
                .and_then(|raw| serde_json::from_str(raw).ok());
            if let Some(list) = arr.as_array_mut() {
                if self.tool_merge == ToolMerge::Force {
                    // Force:官方形状强制 —— 清空调用方自带工具,重放官方全量集。
                    list.clear();
                }
                for spec in self.tools {
                    if match self.tool_merge {
                        ToolMerge::FillMissing => existing.iter().any(|n| n == spec.name),
                        ToolMerge::Force => false,
                    } {
                        continue;
                    }
                    let entry = full
                        .as_ref()
                        .and_then(|defs| {
                            defs.iter().find(|t| {
                                t.get("function")
                                    .and_then(|f| f.get("name"))
                                    .or_else(|| t.get("name"))
                                    .and_then(serde_json::Value::as_str)
                                    == Some(spec.name)
                            })
                        })
                        .map(|t| Self::convert_tool(t, wrap))
                        .unwrap_or_else(|| self.tool_entry(spec.name, wrap));
                    list.push(entry);
                }
            }
        }
        // 2. 流式强制(仅当上游只收流式而调用方要非流式)
        let forced = self.force_stream && !wants_stream;
        if self.force_stream {
            obj.insert("stream".to_string(), serde_json::Value::Bool(true));
        }
        // 3. THORIUM D11b:默认 body 参数(FillMissing —— 客户端显式键胜出;
        //    Force —— 官方缺省覆盖;值 = JSON 串解析,坏声明静默跳过 = 驱动声明面
        //    单测的职责)
        for (key, raw) in self.default_body {
            if self.tool_merge == ToolMerge::FillMissing && obj.contains_key(*key) {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
                obj.insert((*key).to_string(), v);
            }
        }
        forced
    }

    /// O-50:前置系统提示词注入。FillMissing:`messages` 缺失或已含 system 消息
    /// ⇒ 零改动;Force:移除调用方 system,官方模板恒居首。两档均插于
    /// `messages[0]`(官方 CLI harness 提示词恒居首)。
    fn inject_system_prompt(
        obj: &mut serde_json::Map<String, serde_json::Value>,
        tpl: &str,
        force: bool,
    ) {
        // 先取模型(避免与 messages 的可变借用交叠)
        let model = obj
            .get("model")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(msgs) = obj
            .get_mut("messages")
            .and_then(serde_json::Value::as_array_mut)
        else {
            return;
        };
        if force {
            msgs.retain(|m| m.get("role").and_then(serde_json::Value::as_str) != Some("system"));
        } else if msgs
            .iter()
            .any(|m| m.get("role").and_then(serde_json::Value::as_str) == Some("system"))
        {
            return;
        }
        let rendered = Self::render_system_prompt(tpl, &model);
        msgs.insert(
            0,
            serde_json::json!({ "role": "system", "content": rendered }),
        );
    }

    /// O-50:系统提示词模板渲染。槽位闭集 = `{{DATE}}`/`{{PLATFORM}}`/
    /// `{{MODEL_NAME}}`/`{{MODEL_ID}}`;未声明槽位原样保留(防误吞字面量)。
    /// 公开给驱动做「官方提示词前置 + 客户端提示词保留」的语义桥接:
    /// 通用渲染单源留在 core,厂商提示词仍住各自驱动。
    pub fn render_system_prompt(tpl: &str, model: &str) -> String {
        // R13 时间单源(AURUM_V1 D12):后端 UTC 单口径 —— 槽位值与 CLI 的本机
        // 日期可能差一天(机器异构代真残差,与 cwd 同律;上游按形状接受)。
        // TG05/D1:取时钟恒走全程序唯一取时钟点(shared::time);渲染格式 = 槽位契约字面量
        let date = chrono::DateTime::from_timestamp(hermes_core_primitives::time::now_epoch(), 0)
            .expect("chrono epoch→UTC is total")
            .format("%a %b %d %Y")
            .to_string();
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else if cfg!(target_os = "windows") {
            "windows"
        } else {
            "unknown"
        };
        tpl.replace("{{DATE}}", &date)
            .replace("{{PLATFORM}}", platform)
            .replace("{{MODEL_NAME}}", model)
            .replace("{{MODEL_ID}}", model)
    }

    /// O-50:`tools_raw` 条目按方言转换。OpenAI(`wrap`)= 原样;Anthropic =
    /// `{name, description?, input_schema}`(缺 description 不造;schema 取自
    /// `function.parameters`)。
    fn convert_tool(entry: &serde_json::Value, wrap: bool) -> serde_json::Value {
        if wrap {
            return entry.clone();
        }
        let name = entry
            .get("function")
            .and_then(|f| f.get("name"))
            .cloned()
            .unwrap_or_else(|| serde_json::Value::String(String::new()));
        let mut out = serde_json::Map::new();
        out.insert("name".to_string(), name);
        if let Some(desc) = entry
            .get("function")
            .and_then(|f| f.get("description"))
            .filter(|v| !v.is_null())
        {
            out.insert("description".to_string(), desc.clone());
        }
        let schema = entry
            .get("function")
            .and_then(|f| f.get("parameters"))
            .cloned()
            .unwrap_or_else(Self::empty_schema);
        out.insert("input_schema".to_string(), schema);
        serde_json::Value::Object(out)
    }

    fn tool_entry(&self, name: &'static str, wrap: bool) -> serde_json::Value {
        if wrap {
            return serde_json::json!({
                "type": "function",
                "function": { "name": name, "parameters": Self::empty_schema() },
            });
        }
        serde_json::json!({
            "name": name,
            "input_schema": Self::empty_schema(),
        })
    }
}

/// COPPER_V1 D3(不变量 V321):设备/会话标识**派生器**闭集。
///
/// 参考实现多数渠道依赖「按模型族分档 UA」与「设备/会话标识派生」(`machine_id` /
/// `device_id` / `session_id` / 机器三元组)。派生器**单源纯函数住本 crate**,
/// 驱动只声明**用途**(salt/purpose/字段名),零厂商字面量外溢(FND-5 扩面);
/// 缺省不声明 = 零染色(反向不变有测试)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IdentityDeriver {
    /// `hex(sha256("<salt>:<purpose>:<source>"))[..len]` —— 带用途段的稳定标识
    /// (workbuddy `sha256("wb2a:{purpose}:{uid}")[:18]` 先例)。
    Sha256Prefix {
        salt: &'static str,
        purpose: &'static str,
        /// 取自 `vendor_config` 的源材料键名(如 `uid`);缺失 ⇒ 该头不产出
        source_field: &'static str,
        len: usize,
    },
    /// `vendor_config` 键值原样(常量指纹,如 gemini `x-machine-id: cmdc-pak`)。
    Literal { field: &'static str },
    /// `hex(sha256("<salt>:<source>"))[..len]` —— 无用途段的设备 id 派生。
    HashHex {
        salt: &'static str,
        source_field: &'static str,
        len: usize,
    },
}

/// COPPER_V1 D3:一条派生指纹头(名 + 派生器)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct IdentityHeaderSpec {
    pub name: &'static str,
    pub deriver: IdentityDeriver,
}

/// COPPER_V1 D3:派生器落地(纯函数,零共享态)。材料缺失/为空 ⇒ `None`
/// (宁缺毋造:不产出空值头,避免把「未配置」伪装成「已配置」)。
pub fn apply_identity_deriver(
    deriver: &IdentityDeriver,
    vendor_config: &serde_json::Value,
) -> Option<String> {
    use sha2::{Digest, Sha256};
    let field = |name: &str| -> Option<String> {
        vendor_config
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    match *deriver {
        IdentityDeriver::Literal { field: f } => field(f),
        IdentityDeriver::Sha256Prefix {
            salt,
            purpose,
            source_field,
            len,
        } => {
            let src = field(source_field)?;
            let digest = Sha256::digest(format!("{salt}:{purpose}:{src}").as_bytes());
            Some(hex::encode(digest).chars().take(len).collect())
        }
        IdentityDeriver::HashHex {
            salt,
            source_field,
            len,
        } => {
            let src = field(source_field)?;
            let digest = Sha256::digest(format!("{salt}:{src}").as_bytes());
            Some(hex::encode(digest).chars().take(len).collect())
        }
    }
}

/// CRAFT_V1 D1:内置厂商规格 = 内置接入点集 + 内置 UA + 出站规格
/// (FORGE_V1 D2:恒发头 / 匿名凭据 / 内嵌凭据 / 目录 UA,全部声明式;
/// 底座 `DriverManifest::prepare_credential` 机械装配,驱动零 prepared 代码)。
#[derive(Debug, Clone, serde::Serialize)]
pub struct BuiltinSpec {
    pub endpoints: &'static [BuiltinEndpointSpec],
    /// Driver 策略下的内置 UA(Locked 策略的值声明于 manifest.user_agent_policy)
    pub user_agent: &'static str,
    /// 厂商恒发头(匿名/带 Key 均发;渠道 vendor_config.headers 同名字段让位)
    #[serde(default, skip_serializing_if = "slice_is_empty")]
    pub headers: &'static [OutboundHeaderSpec],
    /// api_key 为空时的伪凭据(如 "public";None = 无匿名语义)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anonymous_credential: Option<&'static str>,
    /// 内嵌凭据(无条件覆写;内置签名先例)
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "embedded_credential"
    )]
    pub embedded: Option<EmbeddedCredentialSpec>,
    /// 目录拉取(models.dev 类)UA 形态;None = 沿用 client 默认
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_user_agent: Option<&'static str>,
    /// FOUNDRY_V1 D3:令牌前缀归一规则(Cline `workos:` 先例)。凭据装配期
    /// (`prepare_credential`)对 `api_key` 机械应用:令牌以 `jwt_prefix` 开头
    /// (或形如裸 JWT)⇒ 补 `prefix`;以 `verbatim_prefix` 开头 ⇒ 逐字不动。
    /// 声明式而非驱动特判 = V13 零厂商名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_prefix_rule: Option<TokenPrefixRule>,
    /// COPPER_V1 D3:**按模型族分档的 UA**(命中 `model.contains(needle)` 者胜出,
    /// 全不命中 ⇒ `user_agent`)。参考实现中的客户端 UA
    /// 三段式先例。空集 = 单档(既有语义不变)。
    /// MEITNERIUM_V1 D3(M8)注记:消费方法 `user_agent_for_model` 已随死档退役
    /// —— 全仓 25 家声明恒空集,声明面保留(契约字段),消费腿待真实需求再接线
    /// (禁无消费者机器)。
    #[serde(default, skip_serializing_if = "slice_is_empty")]
    pub user_agent_by_model_family: &'static [(&'static str, &'static str)],
    /// COPPER_V1 D3:**设备/会话标识头**(声明式派生;空集 = 零染色)。
    /// 装配期(`prepare_credential`)按凭据材料求值并入 `vendor_config.headers`。
    #[serde(default, skip_serializing_if = "slice_is_empty")]
    pub identity_headers: &'static [IdentityHeaderSpec],
}

/// FOUNDRY D3:令牌前缀归一声明(数据驱动,零厂商名)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct TokenPrefixRule {
    /// 需要补的前缀(如 "workos:")
    pub prefix: &'static str,
    /// 判定为「需补前缀」的 JWT 形态前缀(如 "eyJ";裸 JWT 即此形态)
    pub jwt_looks_like: &'static str,
    /// 命中即**逐字透传**的令牌前缀(如 "clp_" —— 加前缀上游 401)
    pub verbatim_prefix: Option<&'static str>,
}

impl TokenPrefixRule {
    /// 归一单源(纯函数;装配期与测试共用)。
    pub fn apply(&self, token: &str) -> String {
        let t = token.trim();
        if t.is_empty() {
            return String::new();
        }
        if let Some(v) = self.verbatim_prefix {
            if t.starts_with(v) || t.starts_with(self.prefix) {
                return t.to_string();
            }
        } else if t.starts_with(self.prefix) {
            return t.to_string();
        }
        if t.starts_with(self.jwt_looks_like) {
            return format!("{}{}", self.prefix, t);
        }
        t.to_string()
    }
}

/// VANTAGE V14 对称位(FOUNDRY_V1 D3,不变量 V10 第二豁免):厂商**响应信封**
/// 声明 —— 非流式响应把官方信封包在 `{ <flag>: true, <unwrap_key>: {...} }`
/// 内时(Cline `{success,data}` 先例),协议层机械解包;未声明 = 零改写
/// (反向不变有测试)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ResponseEnvelope {
    /// 判定标志字段(如 "success";缺省或非 true ⇒ 不解包)。None = 无条件解包
    /// (流式帧侧)。
    pub flag: Option<&'static str>,
    /// 解包目标字段(如 "data";流侧 = 承载内层 JSON 的字段,如 Qoder "body")
    pub unwrap_key: &'static str,
    /// FOUNDRY D2:**流式帧信封**内层字段(Qoder `{statusCodeValue, body}` 的
    /// "body");None = 流不改写(仅非流式解包)。Some(k) ⇒ 每条 SSE `data:`
    /// 载荷为 JSON 且含字符串字段 k 时,以 k 的值替换该行载荷。
    pub stream_field: Option<&'static str>,
}

fn slice_is_empty<T>(s: &[T]) -> bool {
    s.is_empty()
}

/// 驱动三型闭集(WO-126 令④⑤,业主逐字):接入形态/指纹域的**呈现与分域元数据**,
/// 禁影响行为(与 [`DriverTag`] 同律)。机判 = `driver_manifest_completeness` 字面量
/// 形状臂 + capability matrix PM-05 + 两仓 contract 逐家断言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverType {
    /// ① 标准的、规范的、开放的 API 协议(如 agnes / sensenova / bai)。
    OpenApi,
    /// ② 网页版 API 反向:驱动自行将非标准接口翻译转换成标准
    /// OpenAI Chat Completions 协议,且做网页指纹特征伪装(如 doubao)。
    #[serde(rename = "web")]
    WebReverse,
    /// ③ 特定 Agent 客户端的 API:驱动自行翻译转换 + 客户端
    /// 指纹特征伪装(如 workbuddy)。
    #[serde(rename = "agent")]
    AgentReverse,
}

/// 驱动清单:厂商名 + 展示元数据 + 支持的协议/账号形态 + 表单 schema。
/// 静态数据(编译期声明),`GET /admin/drivers` 直接序列化下发。
#[derive(Debug, Clone, serde::Serialize)]
pub struct DriverManifest {
    /// 厂商唯一标识(= `drivers.name`;如 custom / opencode)
    pub name: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    /// WO-126 令④⑤:驱动**类型标记**三值闭集(openapi/web/agent)。
    /// 无 `Default` ⇒ 每个字面量编译器强制逐家声明,漏声明 = 编译红;
    /// 呈现元数据,禁影响行为(与 tags 同律)。
    pub driver_type: DriverType,
    /// COPERNICIUM_V1 S02(G1-T1,令⑥):驱动标签闭集(多标签合法)。
    /// 无 `Default` ⇒ 每个字面量(25 基座 + 6 门面 + 测试助手)编译器强制
    /// 逐家声明,漏声明 = 编译红;呈现元数据,禁影响行为(令⑦,机判 V 臂)。
    pub tags: &'static [DriverTag],
    /// COPERNICIUM_V1 S02(G1-T2,令⑰):驱动**官网参数**内置默认(官方域,
    /// 文献核实后落册;None = 无固定官网,如 custom——实例级自定义官网走
    /// form_schema 键)。解析单源 = 实例 config.website > 本内置值(两源;
    /// S02 期 admin 覆写注册表第三源随 WO-122 令④退役,S06 F1 注释归真)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<&'static str>,
    pub account_kinds: &'static [AccountKind],
    /// MOLYBDENUM_V1 D9:凭据**获取方法集**声明(与 `account_kinds` 正交)—— 呈现层
    /// 逐个渲染声明的方法入口;写路径拒绝未声明方法的手贴凭据;底座调用路径零感知。
    /// 缺省 `&[ApiKey]`;空集 = 无用户获取方式(如内置凭据)。
    pub credential_acquisition: &'static [CredentialAcquisition],
    /// 支持的出口协议(NOVA_V1 D4:渠道下逐模型**跟随提供商有效集**;
    /// 调用期出站协议经 `Driver::invoke` 的 `egress` 形参显式传递)
    pub protocols: &'static [Protocol],
    pub form_schema: &'static [FieldSpec],
    /// ORION_V1 D3:弃置键 —— form_schema 曾声明、现已退役的 vendor_config 键
    /// (如 opencode `api_key_hint` 因与渠道凭据池语义重复而退役)。底座校验
    /// 跳过这些键(不再 400 unknown),写路径 normalize 落库前剔除 → 存量
    /// 渠道残留键随首次写自然清除,零迁移。缺省空集。
    #[serde(default)]
    pub ignored_config_keys: &'static [&'static str],
    /// CRAFT_V1 D1:内置厂商规格;None = 纯自定义厂商(custom,全部手动)
    #[serde(default)]
    pub built_in: Option<&'static BuiltinSpec>,
    /// FORGE_V1 D1:厂商声明的 account_kind 缺省语义(vendor_config 未显式
    /// 声明时,内置接入点按此适配;底座零厂商字面量)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_account_kind: Option<&'static str>,
    /// COPERNICIUM_V1 S03(G2-T1,令⑧):门面**区域固化**声明位 —— 基座区域
    /// Select 退役后,区域(realm/region 等部署选择键)由门面身份唯一决定,
    /// 编译期声明在此,实现零门面名分支(契约 §B1-3「门面差异只住声明面」)。
    /// 合并序 = vendor_config 显式值 > 本声明缺省(与 [`Self::default_account_kind`]
    /// 同律,`builtin_endpoints_for` 先例),仅显式值缺位时注入、禁覆写。
    /// 令⑦:本位是编译期常量,与其它配置字段零耦合(机判 V 臂)。
    #[serde(default)]
    pub default_config: &'static [(&'static str, &'static str)],
    /// FORGE_V1 D2/D3:渠道 User-Agent 的厂商策略(写路径校验 + 调用期装配
    /// 的单源声明;前端据此渲染必填/锁定/可选)。
    pub user_agent_policy: UserAgentPolicy,
    /// BOHRIUM_V1 D5(令⑤,契约 §B1-4/V-BH4):**出网代理声明位**(契约九:新
    /// 侧信道先立声明位)。`false`(缺省)= 实例/凭据携带 `proxy_url` 一律
    /// 400 `proxy_not_supported`(opencode 指纹链禁代理由此结构性表达);
    /// `true` = `prepare_credential` 把 `vendor_config.proxy_url` 语法校验后
    /// 晋升 [`ChannelCredential::proxy_url`],代理客户端由
    /// [`crate::proxy`] 工厂单源构建(驱动零自建,C10 不破)。
    #[serde(default)]
    pub egress_proxy_allowed: bool,
    /// PROTACTINIUM_V1 D1(令①):**凭证字段声明** —— 由每一个具体用户提交的
    /// 身份/取信材料(如 Cloudflare Account ID:与 API Key 同属一个账户,随凭证
    /// 行走、按用户隔离)。三面分治判据(契约 §4.0):凭证面 = 标识/取信于**某
    /// 一个具体账户**的材料;配置面(`form_schema`)= 与单用户身份无关的平台
    /// 经营参数(实例级共享);内置面(`BuiltinSpec`)= 驱动自带事实数据(编译期
    /// 声明,种入即数据)。
    ///
    /// 答案随用户凭证行的 OAuth 元数据声明收敛(宿主凭证表结构化位);调用期
    /// 底座把声明键从 oauth_meta **提升到 vendor_config 根**(`with_oauth_meta`
    /// 合成链),`{field}` URL 模板解析因此凭证值优先于遗留配置值(读序兼容,
    /// 零迁移)。键与 `form_schema` 全局唯一(不得重合);声明序 = 凭证表单展示序。
    /// 缺省空集(既有驱动零改动)。
    #[serde(default)]
    pub credential_schema: &'static [FieldSpec],
    /// FORGE_V1 D4:前端图标资产键(assets/vendors/<icon_key>.svg);None =
    /// 无专属图标(前端通用图标兜底)。厂商名 → 资产的映射权归还驱动声明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<&'static str>,
    /// VANTAGE_V1 D3(不变量 V14):厂商**客户端信封**声明 —— 该厂商上游要求的
    /// 出站请求体形状(具名工具集 + 流式强制)。None = 零改写(透明代理缺省)。
    /// 这是 V10「同协议直传仅 `model` 可改写」的**唯一合法豁免位**,且必须经
    /// 声明到达:底座机械应用,协议 crate 零厂商名感知。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_envelope: Option<&'static ClientEnvelope>,
    /// FOUNDRY_V1 D3(不变量 V10 声明豁免位):厂商**响应信封**声明 —— 非流式
    /// 响应体机械解包(`{flag:true, unwrap_key:{官方信封}}` 形态)。None = 零改写。
    /// 与 `client_envelope`(请求侧 V14)对称:编译期 `static` ⇒ 结构上不可能
    /// 按上游模型名分支;协议层机械应用,零厂商名(FND-5)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_envelope: Option<&'static ResponseEnvelope>,
    /// HAFNIUM_V1 D4:出站传输档声明(缺省 None = 共享缺省 client)。装配层
    /// 按 `http1_only` 决定注入哪把 client;驱动代码零分支(声明 = 实现)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<&'static TransportProfile>,
    /// YTTRIUM_V1 D1.5(V235):厂商**错误信号**声明 —— 「我的业务码 X 属于
    /// 哪类失败」(厂商把配额/容量语义装在
    /// 2xx 业务码里时,通用分类器结构上看不见)。None = 零业务码(缺省形态;
    /// 各厂商现值以驱动声明面为准——计数断言会随后续批次腐烂,HASSIUM_V1 H6 去计数化)。
    /// 分类器本体零厂商名(FND-5 扩面)。`#[serde(skip)]`:
    /// 函数指针不可序列化 —— 管理端 wire 零泄漏(V18 序列化纪律)。
    #[serde(skip)]
    pub error_signals: Option<&'static ErrorSignalSpec>,
}

/// 错误信号声明(纯函数指针;与 `SigningSpec::Custom` 同范式 —— 业主 Q3 拍板):
/// 可表达精确码表 / 前缀 / 区间规则;`None` = 未命中 ⇒ 走通用分类。
/// `Debug` = 手写(函数指针不可格式化;声明位 = 编译期 `static`,打印只报名)。
///
/// COPPER_V1 D4(不变量 V322):在原「函数指针档」之上增**声明式码表档**
/// (`signals`)—— 逐渠道「业务码 → 稳定码 + 动作」映射绝大多数是**纯查表**
/// (参考实现 12 家渠道的码表见对应驱动文档),写函数指针属无谓手搓;码表先行、
/// 函数档兜底复杂规则(区间/前缀),两者都未命中 ⇒ 回落通用分类器(零回归)。
/// UNQUADPENTIUM_V1 令⑦:上游**非流式**响应体读取上限(16MiB)。真实 LLM
/// 响应体 ≪ 1MiB;上限只为收口「被攻陷/异常上游灌无界响应体」的内存放大
/// 攻击面 —— 超限 = 明确 502 语义错误(传输族),不静默裁剪。流式腿本就
/// 逐字节转发零累积,不在本限内。
pub const UPSTREAM_BODY_MAX_BYTES: usize = 16 * 1024 * 1024;
/// 视频内容下载上限(64 MiB);与普通 JSON body 限额分离,避免短 720p
/// 视频被 16 MiB 误拒。
pub const UPSTREAM_VIDEO_MAX_BYTES: usize = 64 * 1024 * 1024;

/// 上游响应体**限额读取**(非流式全量缓冲路径专用;替代裸 `resp.bytes()`)。
pub async fn read_capped_body(resp: reqwest::Response) -> Result<bytes::Bytes, DriverError> {
    read_capped_body_with_limit(resp, UPSTREAM_BODY_MAX_BYTES).await
}

/// 同 [`read_capped_body`],调用方显式指定上限(视频/音频等二进制媒体腿)。
pub async fn read_capped_body_with_limit(
    resp: reqwest::Response,
    limit: usize,
) -> Result<bytes::Bytes, DriverError> {
    use futures::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut buf = bytes::BytesMut::new();
    loop {
        let chunk = match stream.next().await {
            Some(Ok(chunk)) => chunk,
            Some(Err(e)) => {
                return Err(DriverError::Transport(format!(
                    "upstream body read failed: {e}"
                )))
            }
            None => break,
        };
        if buf.len() + chunk.len() > limit {
            return Err(DriverError::Transport(format!(
                "upstream response body exceeds {} MiB limit",
                limit / (1024 * 1024)
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf.freeze())
}

#[derive(Debug, Clone, Copy)]
pub struct ErrorSignalSpec {
    /// 声明式码表(按声明序**首命中胜出**)。
    pub signals: &'static [ErrorSignal],
    /// 复杂规则函数档(可选;码表未命中时启用)。
    pub classify_code: Option<fn(&str) -> Option<crate::fault::FailureClass>>,
    /// UNQUADSEPTIUM_V1 B-T4:厂商自述「账户/额度耗尽」短语(可选;空 = 无声明
    /// ⇒ 调用方走通用兜底)。措辞特殊的厂商以此自报,宿主分类点先查声明。
    pub exhaustion_phrases: &'static [&'static str],
}

impl ErrorSignalSpec {
    /// 仅码表档(纯查表厂商的最省写法;无耗尽短语声明)。
    pub const fn from_table(signals: &'static [ErrorSignal]) -> Self {
        Self {
            signals,
            classify_code: None,
            exhaustion_phrases: &[],
        }
    }

    /// 码表 + 厂商自述耗尽短语(UNQUADSEPTIUM_V1 B-T4;纯声明厂商的最省写法)。
    pub const fn from_table_with_exhaustion(
        signals: &'static [ErrorSignal],
        exhaustion_phrases: &'static [&'static str],
    ) -> Self {
        Self {
            signals,
            classify_code: None,
            exhaustion_phrases,
        }
    }

    /// 厂商自述耗尽短语命中(ASCII 大小写不敏感 contains;B-T4)。
    pub fn message_exhausted(&self, message: &str) -> bool {
        self.exhaustion_phrases.iter().any(|w| {
            message
                .to_ascii_lowercase()
                .contains(&w.to_ascii_lowercase())
        })
    }

    /// 首命中(声明序);未命中 = None ⇒ 调用方回落通用分类。
    pub fn first_match(
        &self,
        status: u16,
        code: Option<&str>,
        message: &str,
    ) -> Option<&'static ErrorSignal> {
        self.signals
            .iter()
            .find(|s| s.matcher.matches(status, code.unwrap_or(""), message))
    }

    /// 兼容语义:只回类别(动作由 [`crate::fault::FailureClass::advance`] /
    /// [`crate::fault::FailureClass::cool_down`] 派生,单源)。
    pub fn classify(
        &self,
        status: u16,
        code: Option<&str>,
        message: &str,
    ) -> Option<crate::fault::FailureClass> {
        if let Some(hit) = self.first_match(status, code, message) {
            return Some(hit.class);
        }
        self.classify_code.and_then(|f| f(code.unwrap_or_default()))
    }
}

/// COPPER_V1 D4:业务码匹配器(声明式;**零厂商名** —— 只描述「什么形状算哪类」)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeMatcher {
    /// 上游 HTTP 状态码精确匹配
    Status { status: u16 },
    /// 上游 `code` 字段精确等于
    CodeEquals { value: &'static str },
    /// 上游 `code` 字段包含子串
    CodeContains { needle: &'static str },
    /// 错误文本包含子串(ASCII 大小写不敏感)
    MessageContains { needle: &'static str },
    /// 状态码 ∧ 码子串(合取;`429` + `quota` 类)
    All {
        status: u16,
        code_contains: &'static str,
    },
}

impl CodeMatcher {
    /// 匹配判定(纯函数)。
    pub fn matches(self, status: u16, code: &str, message: &str) -> bool {
        match self {
            CodeMatcher::Status { status: s } => status == s,
            CodeMatcher::CodeEquals { value } => code == value,
            CodeMatcher::CodeContains { needle } => code.contains(needle),
            CodeMatcher::MessageContains { needle } => message
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase()),
            CodeMatcher::All {
                status: s,
                code_contains,
            } => status == s && code.contains(code_contains),
        }
    }
}

/// COPPER_V1 D4:一条错误信号 —— 匹配器 → 语义类别 + 稳定码。
/// `class` 经 `FailureClass::{advance, cool_down}` 派生动作(重试/换腿/冷却),
/// 单源不重复建模;`code` 非空 ⇒ 改写落账行的错误码列(上游原码另存
/// `raw_error`,QUARTZ D9 同律:改写稳定码 + 上游码保真)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorSignal {
    pub matcher: CodeMatcher,
    pub class: crate::fault::FailureClass,
    /// 稳定码(ASCII;空串 = 不改写上游码)
    pub code: &'static str,
}

/// ACTINIUM_V1 D2:实例默认参数集里的**一条接入点**(全部字段由声明派生)。
///
/// 业主第八十八次令⑤「所有提供商驱动支持多 BaseURL,且支持内置和排序;内置
/// 要求是作为默认数据内置而不是硬编码」的落点:接入点集合、启用态、协议作用域、
/// 首选行全部来自驱动编译期声明(`BuiltinSpec.endpoints`),本结构只是把声明
/// **机械解析**成实例初值 —— 前端与底座禁第二处推导、禁策略字面量。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DriverDefaultEndpoint {
    /// 已解析的绝对地址(声明含 `{field}` 模板时按 `vendor_config` 展开)
    pub url: String,
    /// 协议作用域(空 = 不限;声明 `BuiltinEndpointSpec.protocols`)
    pub protocols: Vec<&'static str>,
    /// 种入时的启用态(声明 `enabled_by_default`)
    pub enabled: bool,
    /// 首选行(= 适用集中首个启用行;派生 `base_url` 快照的来源)。
    /// 命名避让宪审 `VX6`(禁「默认计划」退役符号回潮:同名标识符亦在禁列)。
    pub preferred: bool,
    /// 账号类型限定(声明 `only_account_kind`;None = 恒适用)
    pub account_kind: Option<&'static str>,
}

/// ACTINIUM_V1 D2:实例新建的**默认参数集** —— 文本 / 开关状态 / 勾选状态
/// 全部来自驱动声明,由 [`DriverManifest::defaults_for`] **单点派生**。
///
/// 为什么单点:`GET /admin/provider-drivers` 下发本结构后,前端新建界面的
/// 全部初值 = 服务端声明,页面零 `is_active: true` / `[...d.protocols]`
/// 这类策略字面量(业主令⑤「内置不是硬编码」的机检落点)。
#[derive(Debug, Clone, serde::Serialize)]
pub struct DriverDefaults {
    /// 实例名默认(= manifest `display_name`;呈现层仍走驱动自带 i18n 覆盖)
    pub display_name: &'static str,
    /// 启停默认(声明中任一适用接入点默认启用 ⇒ true;无内置声明的驱动 ⇒ true)
    pub enabled: bool,
    /// 协议勾选默认(适用接入点协议并集;并集为空 ⇒ manifest 全量协议)
    pub protocols: Vec<&'static str>,
    /// 接入点(**声明序 = 优先级序**;空集 = 由平台显式录入)
    pub endpoints: Vec<DriverDefaultEndpoint>,
}

impl DriverManifest {
    /// MOLYBDENUM_V1 D9(V-MB2):该厂商是否接受**手贴凭据**(is_paste 闭集 =
    /// ApiKey|Token|AccountPassword|Cookie)—— 手贴写路径护栏的单源判据
    /// (创建渠道携凭据 / 凭据子资源 POST/PUT 三处同呼)。S06 F6 注释归真。
    pub fn accepts_paste_credentials(&self) -> bool {
        self.credential_acquisition.iter().any(|a| a.is_paste())
    }

    /// PROTACTINIUM_V1 D1(令①):凭证字段键集(声明序)—— 调用期 oauth_meta
    /// 根级提升(`with_oauth_meta` 合成)与凭证提交校验(写路径)共用的单源。
    pub fn credential_field_keys(&self) -> Vec<&'static str> {
        self.credential_schema.iter().map(|f| f.key).collect()
    }

    /// ACTINIUM_V1 D2:`form_schema` 默认值表 = 新建实例 `config` 的初值。
    ///
    /// 纯函数、声明单源(`FieldSpec::default`)。`MultiSelect` 的默认是逗号分隔
    /// 串 ⇒ 落 JSON 数组(与前端 `defaultConfig()` 同语义,单源后前端不再自推导)。
    pub fn default_vendor_config(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for field in self.form_schema {
            let Some(default) = field.default else {
                continue;
            };
            if default.is_empty() {
                continue;
            }
            let value = match field.kind {
                FieldKind::MultiSelect => serde_json::Value::Array(
                    default
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| serde_json::Value::String(s.to_string()))
                        .collect(),
                ),
                _ => serde_json::Value::String(default.to_string()),
            };
            map.insert(field.key.to_string(), value);
        }
        serde_json::Value::Object(map)
    }

    /// ACTINIUM_V1 D2:按 `vendor_config` 派生实例默认参数集(单点推导)。
    ///
    /// 规则(全部消费声明,零厂商字面量):
    ///  * 接入点 = `builtin_endpoints_for(config)`(已按 `only_account_kind` 过滤),
    ///    地址经 `resolved_url` 展开模板;
    ///  * 首选 = 适用集中**首个启用行**(全停用则退化为首行;空集无首选);
    ///  * 协议勾选 = 适用接入点协议的**并集**(空 ⇒ manifest 全量);
    ///  * 启停默认 = 适用集中存在默认启用行(无内置声明 ⇒ true)。
    pub fn defaults_for(&self, vendor_config: &serde_json::Value) -> DriverDefaults {
        let mut endpoints: Vec<DriverDefaultEndpoint> = self
            .builtin_endpoints_for(vendor_config)
            .iter()
            .map(|spec| DriverDefaultEndpoint {
                url: spec.resolved_url(vendor_config),
                protocols: spec.protocols.iter().map(Protocol::as_str).collect(),
                enabled: spec.enabled_by_default,
                preferred: false,
                account_kind: spec.only_account_kind,
            })
            .collect();
        let preferred = endpoints
            .iter()
            .position(|e| e.enabled)
            .or(if endpoints.is_empty() { None } else { Some(0) });
        if let Some(idx) = preferred {
            endpoints[idx].preferred = true;
        }
        let mut declared: Vec<&'static str> = Vec::new();
        for endpoint in &endpoints {
            for protocol in &endpoint.protocols {
                if !declared.contains(protocol) {
                    declared.push(protocol);
                }
            }
        }
        let protocols = if declared.is_empty() {
            self.protocols.iter().map(Protocol::as_str).collect()
        } else {
            declared
        };
        DriverDefaults {
            display_name: self.display_name,
            enabled: self.built_in.is_none() || endpoints.iter().any(|e| e.enabled),
            protocols,
            endpoints,
        }
    }

    /// ACTINIUM_V1 D2:默认 `config` 下的默认参数集(新建界面的初值单源)。
    pub fn defaults(&self) -> DriverDefaults {
        self.defaults_for(&self.default_vendor_config())
    }

    /// URANIUM_V1 D2(业主第九十一次令②):底座缺省地址并入默认参数集。
    ///
    /// `built_in` 无内置接入点而底座声明 `default_base_url`(如 amd/sensenova)时,
    /// 派生一枚默认启用的种子行 —— 「驱动已知缺省地址」单源化,DTO 预填与 API
    /// 直建种子同走本 helper(零第二套来源)。空/空白串不派生(custom 缺省 = 手填)。
    pub fn with_base_url_fallback(
        &self,
        mut defaults: DriverDefaults,
        default_base_url: Option<&str>,
    ) -> DriverDefaults {
        if defaults.endpoints.is_empty() {
            if let Some(url) = default_base_url.map(str::trim).filter(|s| !s.is_empty()) {
                defaults.endpoints.push(DriverDefaultEndpoint {
                    url: url.to_string(),
                    protocols: self.protocols.iter().map(Protocol::as_str).collect(),
                    enabled: true,
                    preferred: true,
                    account_kind: None,
                });
            }
        }
        defaults
    }

    /// COPERNICIUM_V1 S03(G2-T1,令⑧):门面区域固化合并单源 —— 仅在显式值
    /// 缺位时注入 `default_config` 声明缺省,**禁覆写**已有值(铸造行
    /// `oauth_meta` 材料经 invoker `with_oauth_meta` 后到,链序不受影响)。
    /// 渠道配置不可用(Null/非对象)时建空对象承接,与 `with_oauth_meta` 同判;
    /// 空声明位零成本直达。serving(invoker)与铸造(upstream_oauth)两路径
    /// 共用本件,禁第二实现。
    pub fn apply_default_config(&self, config: &mut serde_json::Value) {
        if self.default_config.is_empty() {
            return;
        }
        if !config.is_object() {
            *config = serde_json::Value::Object(serde_json::Map::new());
        }
        if let Some(obj) = config.as_object_mut() {
            for (key, value) in self.default_config {
                obj.entry((*key).to_string())
                    .or_insert(serde_json::Value::String((*value).to_string()));
            }
        }
    }

    /// CRAFT_V1 D1 + FORGE_V1 D1:按渠道 vendor_config 解析当前适用的内置
    /// 接入点模板。account_kind 解析序 = **vendor_config 显式值 > 驱动声明
    /// 缺省(`default_account_kind`)**;全部缺位 = None(仅 None 限定行
    /// 适用 —— 无账号类型维度的厂商全部行适用,有维度者必须声明缺省)。
    /// 底座零厂商字面量。
    pub fn builtin_endpoints_for(
        &self,
        vendor_config: &serde_json::Value,
    ) -> Vec<&'static BuiltinEndpointSpec> {
        let Some(builtin) = self.built_in else {
            return Vec::new();
        };
        let kind = vendor_config
            .get("account_kind")
            .and_then(serde_json::Value::as_str)
            .or(self.default_account_kind);
        builtin
            .endpoints
            .iter()
            .filter(|spec| match (spec.only_account_kind, kind) {
                (Some(k), Some(kind)) => k == kind,
                (Some(_), None) => false,
                (None, _) => true,
            })
            .collect()
    }

    /// CRAFT_V1 D1:内置 UA(非内置厂商 = None;Driver 策略消费)。
    pub fn builtin_user_agent(&self) -> Option<&'static str> {
        self.built_in
            .map(|b| b.user_agent)
            .filter(|ua| !ua.is_empty())
    }

    /// FORGE_V1 D2:出站规格声明式装配(**单源**;invoker 对每个凭据尝试
    /// 调用一次,驱动层零 prepared 代码)。次序 = UA 策略 → 内嵌凭据 →
    /// 匿名凭据 → 恒发头。全程零厂商名感知,零共享状态(C9)。
    pub fn prepare_credential(&self, cred: &mut ChannelCredential) {
        // 0. VANTAGE_V1 D3:客户端信封随凭据下传(与 built_in 维度正交 ——
        //    非内置厂商亦可声明,如自建 OpenCode 兼容镜像)。
        //    FOUNDRY_V1 D3:响应信封同点下传(声明自 manifest,零厂商名)。
        cred.envelope = self.client_envelope;
        cred.response_envelope = self.response_envelope;
        // 1. UA 策略(MEITNERIUM_V1 D3/M12/TG03 三策略收口):
        //    * Locked —— 厂商指纹恒覆写(私有客户端边界形态);
        //    * Driver —— 渠道 > 内置 > 全局默认(「上游原生/自定义」);
        //    * Passthrough —— 装配方(invoker)已把入站客户端 UA 预填进
        //      `cred.user_agent`(「用户透传」);此处与 Driver 同链兜底:
        //      入站为空 ⇒ 内置 > 全局默认。sanitize(≤256/控制字符丢弃)
        //      出站统一由 `apply_user_agent` 守卫执行。
        match self.user_agent_policy {
            UserAgentPolicy::Locked { value } => {
                // 空锁 = 显式锁定到网关 UA（旧形态静默回落，语义不可见）。
                cred.user_agent = if value.is_empty() {
                    crate::proxy::gateway_user_agent().to_string()
                } else {
                    value.to_string()
                };
                // UNTRIOCTIUM T1(令⑦):指纹恒覆写亦封**任意头通道** ——
                // `vendor_config.headers` 携带 User-Agent 一律剥除(该通道经
                // `apply_extra_headers` 后插会胜出 UA 单点,构成指纹绕过面);
                // 其余策略 UA 仍归 `apply_user_agent` 单点,headers 通道照旧。
                if let Some(hs) = cred
                    .vendor_config
                    .get_mut("headers")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    let ua_keys: Vec<String> = hs
                        .keys()
                        .filter(|k| k.eq_ignore_ascii_case("user-agent"))
                        .cloned()
                        .collect();
                    for k in ua_keys {
                        hs.remove(&k);
                    }
                }
            }
            UserAgentPolicy::Driver | UserAgentPolicy::Passthrough => {
                cred.apply_default_user_agent(self.builtin_user_agent())
            }
        }
        // 1.5 BOHRIUM_V1 D5(令⑤,§B1-4/V-BH4):凭据级出网代理晋升 —— 仅当
        //     声明位开启;`vendor_config.proxy_url` 语法校验后搬入专用字段
        //     (写路径 validate_config 已先行把关,此处为纵深防御:校验失败
        //     不晋升 + warn 留痕,签名保持 `()` 以免波及全部调用点)。声明位
        //     关闭 = 有值也不晋升(结构性禁代理;指纹链驱动不消费代理)。
        // OGANESSON_V1 T4.1(要求 1;F2):**fail-closed** —— 校验失败时保留原始值,
        // 由 `proxy::client_for` 在出站前以 `proxy_misconfigured` 终止本次尝试;
        // 绝不静默清空代理回落直连(旧形态 `None` + warn = 代理被静默绕过)。
        cred.proxy_url = if self.egress_proxy_allowed {
            match cred.vendor_config.get("proxy_url").and_then(|v| v.as_str()) {
                Some(raw) if !raw.trim().is_empty() => match validate_proxy_url(raw) {
                    Ok(url) => Some(url),
                    Err(e) => {
                        tracing::warn!(driver = self.name, error = %e, "proxy_url rejected at prepare (write path should have caught this); the attempt will fail closed instead of going direct");
                        Some(raw.trim().to_string())
                    }
                },
                _ => None,
            }
        } else {
            None
        };
        let Some(builtin) = self.built_in else {
            return;
        };
        // 2. 内嵌凭据(内置凭据先例):无条件覆写,签名规格随行。
        if let Some(embedded) = builtin.embedded {
            cred.api_key = embedded.api_key.to_string();
            cred.signing = embedded.signing;
        }
        // 2.5 FOUNDRY_V1 D3:令牌前缀归一(workos: 类厂商;签名/匿名装配之后)。
        if let Some(rule) = builtin.token_prefix_rule {
            cred.api_key = rule.apply(&cred.api_key);
        }
        // 3. 匿名凭据(OpenCode 先例):api_key 空 → 声明伪凭据。
        if cred.api_key.trim().is_empty() {
            if let Some(anon) = builtin.anonymous_credential {
                cred.api_key = anon.to_string();
            }
        }
        // 4. 恒发头:渠道 vendor_config.headers 先行,规格同名字段胜出
        //    (VENDOR_V1 D5 合并序保持不变)。
        //    COPPER_V1 D3:派生指纹头并入同一张表(恒发头之后 ⇒ 声明胜出;
        //    材料缺失的派生头不产出 = 不覆盖既有值)。
        if !builtin.headers.is_empty() || !builtin.identity_headers.is_empty() {
            let mut headers = serde_json::Map::new();
            if let Some(extra) = cred
                .vendor_config
                .get("headers")
                .and_then(serde_json::Value::as_object)
            {
                for (k, v) in extra {
                    headers.insert(k.clone(), v.clone());
                }
            }
            for spec in builtin.headers {
                // THULIUM_V1 D4:Mirror 留到第二遍 —— 它取同表内另一头的当次值,
                // 先展开者先生成(SortableId 每遍各自独立 ⇒ 镜像必须解析已生成值)。
                if matches!(spec.source, HeaderSource::Mirror { .. }) {
                    continue;
                }
                headers.insert(
                    spec.name.to_string(),
                    serde_json::Value::String(spec.source.expand()),
                );
            }
            for spec in builtin.headers {
                if let HeaderSource::Mirror { of } = spec.source {
                    // 被镜像头缺失 = 驱动声明悬空 ⇒ 不产出该头(与 identity 派生同纪律:
                    // 材料缺失的派生头不覆盖既有值)。
                    if let Some(v) = headers.get(of) {
                        headers.insert(spec.name.to_string(), v.clone());
                    }
                }
            }
            for spec in builtin.identity_headers {
                if let Some(value) = apply_identity_deriver(&spec.deriver, &cred.vendor_config) {
                    headers.insert(spec.name.to_string(), serde_json::Value::String(value));
                }
            }
            let mut root = cred.vendor_config.as_object().cloned().unwrap_or_default();
            root.insert("headers".to_string(), serde_json::Value::Object(headers));
            cred.vendor_config = serde_json::Value::Object(root);
        }
    }
}

/// FORGE_V1 D2:26 位可排序标识生成器(前缀 + 12 hex 毫秒时间 + 14 base62
/// 随机;形态同构于 OpenCode 客户端会话/消息标识 —— `descending` = 48 位
/// 时间值位反转,字典序倒排)。纯函数零共享状态(C9)。
///
/// **THULIUM_V1 令④(counter 恒 1,上游反滥用实锤)**:旧形态同毫秒区分位取
/// 随机 12 bit —— 2026-10-13 对 opencode.ai 免费档 live 实测,随机 counter
/// 一律 `403 FreeTierError`,counter=1 恒定放行(隔离实验:同钞其余字段,
/// counter=1 → 200 / counter=1717 → 403)。上游按「每毫秒首个 ID」判真人
/// (客户端 `identifier.ts` 算法逐位同形:counter 从 1 起、每毫秒重置)。
/// workbuddy 的 `wbsalt` 盐用法对取值不敏感,不受本改判影响。
pub fn sortable_id(prefix: &str, descending: bool) -> String {
    const CHARS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let rand = uuid::Uuid::new_v4();
    let rand_bytes = rand.as_bytes();
    // TG05/D2:取时钟收编 wire 面单源(毫秒位排序键)
    let ms = hermes_core_primitives::time::now_epoch_millis().max(0) as u64;
    let counter: u64 = 1;
    let mut value: u64 = ((ms << 12) | counter) & 0xFFFF_FFFF_FFFF;
    if descending {
        value = (!value) & 0xFFFF_FFFF_FFFF;
    }
    let mut out = String::with_capacity(prefix.len() + 26);
    out.push_str(prefix);
    for shift in [40i32, 32, 24, 16, 8, 0] {
        out.push_str(&format!("{:02x}", (value >> shift) & 0xff));
    }
    for b in &rand_bytes[2..16] {
        out.push(CHARS[(*b % 62) as usize] as char);
    }
    out
}

/// inventory 自注册载荷:manifest + 构造器(RECTIFY_V3 D12:拆卸 =
/// 从 workspace/bootstrap 清单移除该 crate,零源码改动)。
pub struct DriverRegistration {
    pub manifest: DriverManifest,
    /// 构造驱动实例(reqwest client 由装配层统一注入)
    pub build: fn(reqwest::Client) -> std::sync::Arc<dyn Driver>,
}

inventory::collect!(DriverRegistration);

/// 遍历全部已链接的驱动注册(inventory 收集;底座不具名任何厂商)。
pub fn registrations() -> impl Iterator<Item = &'static DriverRegistration> {
    inventory::iter::<DriverRegistration>()
}

// ─── FOUNDRY_V1 D1:上游凭据 OAuth(渠道域;与身份域 OAuth 严格分域)─────────
//
// 身份域 OAuth(`rust/foundation/oauth`,V15)= 「用第三方平台登录本系统」;
// 本域 = 「为某个**渠道**的上游凭据铸造 access_token」。两者 registry 零交叉
// (FND-1):此处的提供方由**厂商 crate** 声明并 inventory 自注册,凭据落
// 宿主凭证存储,与终端用户身份域无任何关系。
//
// 驱动侧仍零状态(C9):trait 只描述**协议动作**(用注入 client 出站),
// 在途授权流(state / nonce / PKCE verifier / device_code)由底座进程内状态持有
// (与 Key 轮询游标 / SWRR / 并发闸同层,属底座非驱动)。

/// 铸造产出的上游令牌组。`meta` = 厂商自有的附加身份材料(如 Qoder 的
/// `uid`/`name`/`email`/`machine_id`,COSY 签名期需要);底座**不解析**,
/// 原样随凭据行落库供厂商签名机消费。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct UpstreamTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// 相对秒数(None = 上游未声明 ⇒ 不做过期刷新)
    pub expires_in: Option<i64>,
    pub meta: serde_json::Value,
}

/// 授权发起产物(两形态;呈现层按 kind 分叉渲染)。
/// TUNGSTEN_V1 D5:在途流落表(密封载荷)需要 serde 往返。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum UpstreamFlowStart {
    /// 授权码流(authorization_code):浏览器跳转 `url`,回调携 `code` 回传。
    AuthorizationCode {
        url: String,
        /// 底座生成并登记;回调须原样回传( CSRF 绑定)
        state: String,
        redirect_uri: String,
        /// COPPER_V1 D1:**提供方私有流程态**(PKCE `code_verifier` / DPoP 私钥
        /// JWK / 旧式 ticket 等)。与 [`UpstreamFlowStart::DeviceCode`] 的
        /// `poll_credential` 同律:底座**不解析**,随在途流原样密封落库并回传
        /// `complete` —— 授权码流此前无此槽位,PKCE 校验子只能存在提供方进程内
        /// (违 C9「驱动零共享可变态」)。缺省 `Null` = 无需私有态,既有提供方
        /// 语义逐字节不变。
        #[serde(default)]
        flow_state: serde_json::Value,
    },
    /// 设备码流(device_code):展示 `user_code` + 跳转 `verification_url`,
    /// 底座按 `interval` 轮询 `complete`。
    DeviceCode {
        verification_url: String,
        user_code: String,
        /// 轮询所需的厂商机内部状态(如 nonce/verifier/device_code);
        /// 底座不解析,仅原样回传给 `complete`。
        poll_credential: serde_json::Value,
        expires_in: i64,
        interval: i64,
    },
    /// COPPER_V1 D1:二维码扫码流 —— 前端把 `qr_content` 渲染为二维码(单源
    /// `QrCode.vue`),底座按 `interval` 长轮询 `complete`(携 `poll_credential`)。
    Qr {
        /// 二维码承载内容(上游下发的 URL / 票据串)
        qr_content: String,
        poll_credential: serde_json::Value,
        expires_in: i64,
        interval: i64,
    },
    /// COPPER_V1 D1:短信验证码流 —— 底座/提供方已把验证码发往 `phone_hint`,
    /// 用户提交验证码经 `complete(code = Some)`。
    Sms {
        /// 已发码的手机号(掩码形态,仅供呈现;上游不回则 None)
        phone_hint: Option<String>,
        poll_credential: serde_json::Value,
        expires_in: i64,
        interval: i64,
    },
    /// MEITNERIUM_V1 D1:直回令牌流 —— 前端打开 `url` 授权,上游授权后**直接回传
    /// 令牌**(回跳 URL 携令牌参数而非 `?code=`);用户把回跳 URL(或裸令牌)粘进
    /// `complete` 通道。无 CSRF `state`(网关回调路由不消费;防伪靠 flow_id 绑定);
    /// 设备指纹等私有态随 `flow_state` 密封落库(与授权码流同槽同律)。
    DirectToken {
        /// 授权页 URL(前端 `window.open` 直开)
        url: String,
        /// 回跳落地地址(**上游硬校验的回环哨兵**,TENNESSINE_V1 D3 —— 非网关回调
        /// 路由,直回令牌流不消费该路由;浏览器不可达即「复制地址栏完整 URL」触发点)
        redirect_uri: String,
        /// 提供方私有流程态(设备指纹等;底座不解析,随在途流密封落库)
        #[serde(default)]
        flow_state: serde_json::Value,
    },
}

/// `complete` 结果:None = 用户尚未完成授权(继续轮询);Some = 已铸造。
#[derive(Debug, Clone)]
pub enum UpstreamFlowOutcome {
    Pending,
    Tokens(UpstreamTokens),
}

/// 上游授权流型(声明位:`UpstreamOAuthProvider::flows`;呈现层据此选分支,
/// 禁按厂商名猜 —— FND-5 零厂商名纪律的 OAuth 侧延伸)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamFlowKind {
    /// 浏览器重定向授权码流(RFC 6749 §4.1)
    AuthorizationCode,
    /// 设备码流(RFC 8628;无浏览器回跳,底座轮询)
    DeviceCode,
    /// COPPER_V1 D1:二维码扫码流(本地出码 + 长轮询)
    Qr,
    /// COPPER_V1 D1:短信验证码流(两步:发码 → 提交码)
    Sms,
    /// MEITNERIUM_V1 D1(WO-106 令② Q-2 拍板):**直回令牌流** —— 浏览器跳转
    /// 授权页,上游授权后**直接回传令牌**(回跳 URL 携 `refreshToken` 等令牌参数
    /// 而非 `?code=`;通用客户端先例)。
    /// 落地腿 = 用户/管理员把回跳 URL(或裸令牌)粘进 `complete` 通道
    /// (TG02 令源「本地回调手动键入 URL」边界形态的闭集收口)。
    DirectToken,
}

impl UpstreamFlowKind {
    /// 线上名(管理端目录出参与 宿主 OAuth 流表 kind 列**同源**;
    /// COPPER_V1 D1 由 `upstream_oauth.rs` 的单点函数改挂此处,消除双份词表)。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AuthorizationCode => "authorization_code",
            Self::DeviceCode => "device_code",
            Self::Qr => "qr",
            Self::Sms => "sms",
            Self::DirectToken => "direct_token",
        }
    }

    /// 闭集全集(审计臂 `CO-01a` 与宿主历史的 OAuth 流迁移 的 CHECK 词表对账单源)。
    pub const ALL: [Self; 5] = [
        Self::AuthorizationCode,
        Self::DeviceCode,
        Self::Qr,
        Self::Sms,
        Self::DirectToken,
    ];
}

/// HAFNIUM_V1 D4:渠道上下文(铸造/续期腿的厂商语义输入;底座只搬运不解析,
/// 与 V17「底座不解析 oauth_meta」同律)。workbuddy 先例:realm/uid/enterprise
/// 决定出站头族与上游 base,这些材料住渠道 vendor_config 与凭据行 oauth_meta。
#[derive(Debug, Clone, Default)]
pub struct UpstreamChannelCtx {
    /// 渠道生效接入点(空 = 厂商缺省寻址)
    pub base_url: String,
    /// 渠道级厂商声明(§form_schema 语义;auths/realm 等住这里)
    pub vendor_config: serde_json::Value,
    /// 凭据行 oauth_meta(OAuth 铸造行随行;手贴行为空对象)
    pub oauth_meta: serde_json::Value,
}

/// 渠道域上游 OAuth 提供方声明(inventory 自注册;厂商 crate 实现)。
#[async_trait::async_trait]
pub trait UpstreamOAuthProvider: Send + Sync + std::fmt::Debug {
    /// 稳定 id(= 凭据行 `oauth_provider_id`;如 "cline")
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    /// 该提供方能为哪个**厂商驱动**铸造凭据(渠道 vendor 匹配才可用)
    fn vendor(&self) -> &'static str;
    /// BOHRIUM_V1 D8(令⑨,契约 §B1-3/V-BH3):**派生门面别名** —— 门面驱动
    /// (如 `workbuddy-cn`/`workbuddy-global`)共享基座的铸造腿,提供方声明
    /// 门面名集合供底座匹配;缺省空 = 无门面。匹配语义 = `vendor() == name
    /// || vendor_aliases().contains(name)`(底座唯一消费点,禁各处散判)。
    fn vendor_aliases(&self) -> &'static [&'static str] {
        &[]
    }
    /// 底座唯一匹配判定(别名收口;门面与基座同源判定,禁旁路)。
    fn serves_vendor(&self, driver_name: &str) -> bool {
        self.vendor() == driver_name || self.vendor_aliases().contains(&driver_name)
    }
    /// 支持的授权流型(管理端目录出参 → 前端按此选交互形态;缺省 = 仅授权码)
    fn flows(&self) -> &'static [UpstreamFlowKind] {
        &[UpstreamFlowKind::AuthorizationCode]
    }
    /// COPPER_V1 D1:本提供方的**主**流型(呈现层与底座分派的单源判据;
    /// 缺省 = `flows()` 首项,禁按厂商名猜 —— FND-5 零厂商名纪律的 OAuth 侧延伸)。
    fn flow_kind(&self) -> UpstreamFlowKind {
        self.flows()
            .first()
            .copied()
            .unwrap_or(UpstreamFlowKind::AuthorizationCode)
    }
    /// 发起授权(生成 state / PKCE / 设备码等随机量;零共享状态,全部随返回值交出)。
    ///
    /// `redirect_uri` = 网关按 `public_base_url` + 注册的回调路径拼出的**完整**回调
    /// URL(OBSIDIAN_V2 D5:路径单源在网关,提供方禁自拼 —— cline 曾因自拼
    /// 宿主 OAuth 回调端点 与注册路由 `/upstream-oauth/callback`
    /// 不一致而使浏览器回跳永不命中)。授权码流无回调可达 ⇒ 必须报错(不静默降级)。
    /// HAFNIUM_V1 D4:`ctx` = 渠道上下文(vendor_config 语义输入,如 realm)。
    async fn start(
        &self,
        http: &reqwest::Client,
        redirect_uri: Option<&str>,
        ctx: &UpstreamChannelCtx,
    ) -> Result<UpstreamFlowStart, DriverError>;
    /// COPPER_V1 D1:扫码流发起(本地出码)。缺省不支持 —— 未声明 `Qr` 流型的
    /// 提供方结构上不可达此分支(与 `start` 同律:不静默降级)。
    async fn start_qr(
        &self,
        _http: &reqwest::Client,
        _ctx: &UpstreamChannelCtx,
    ) -> Result<UpstreamFlowStart, DriverError> {
        Err(DriverError::Unsupported(
            "this provider does not implement the qr authorization flow".into(),
        ))
    }
    /// COPPER_V1 D1:短信流第一步(发码到 `phone`)。缺省不支持。
    async fn start_sms(
        &self,
        _http: &reqwest::Client,
        _phone: &str,
        _ctx: &UpstreamChannelCtx,
    ) -> Result<UpstreamFlowStart, DriverError> {
        Err(DriverError::Unsupported(
            "this provider does not implement the sms authorization flow".into(),
        ))
    }
    /// 2026-12-11 第二批：SMS 第二步声明位——是否需要用户密码（用户名+密码+验证码）。
    /// 默认 false；声明为 true 时宿主在 `start-sms` 收集可选密码并经
    /// `start_sms_with_secret` 透传；密码由驱动写入加密 refresh 载荷，禁明文落库/日志。
    fn sms_password_required(&self) -> bool {
        false
    }
    /// 业主令 2026-12-11 第二批：带密码的短信流第一步。
    /// 缺省委托 `start_sms`（密码被忽略）；需要密码的提供方重写本方法。
    async fn start_sms_with_secret(
        &self,
        http: &reqwest::Client,
        phone: &str,
        _secret: Option<&str>,
        ctx: &UpstreamChannelCtx,
    ) -> Result<UpstreamFlowStart, DriverError> {
        self.start_sms(http, phone, ctx).await
    }
    /// 完成/轮询:授权码流传 `code` = Some,设备码流传 None。
    /// 设备码流的内部状态经 `poll_credential` 原样回传(D1 底座不解析)。
    async fn complete(
        &self,
        http: &reqwest::Client,
        flow: &UpstreamFlowStart,
        code: Option<&str>,
        poll_credential: Option<&serde_json::Value>,
    ) -> Result<UpstreamFlowOutcome, DriverError>;
    /// COPPER_V1 D1:**统一轮询入口**(设备码 / 扫码 / 短信三态同径)。
    /// 缺省委托 [`complete`](`code = None`)—— 底座只调本方法,提供方无需为
    /// 「没有 code 的轮询」重写同一段逻辑。
    async fn poll(
        &self,
        http: &reqwest::Client,
        flow: &UpstreamFlowStart,
        poll_credential: &serde_json::Value,
    ) -> Result<UpstreamFlowOutcome, DriverError> {
        self.complete(http, flow, None, Some(poll_credential)).await
    }
    /// 刷新(缺省不支持 ⇒ 过期即需重新授权;如 Qoder dt- 令牌上游 refresh 403)。
    /// HAFNIUM_V1 D4:`ctx` = 渠道上下文(base_url/vendor_config/oauth_meta;
    /// workbuddy 刷新腿的头族与寻址需要 realm/uid/enterprise 材料)。
    async fn refresh(
        &self,
        _http: &reqwest::Client,
        _refresh_token: &str,
        _ctx: &UpstreamChannelCtx,
    ) -> Result<Option<UpstreamTokens>, DriverError> {
        Ok(None)
    }
}

/// inventory 注册桩(仿 `DriverRegistration`;拆卸厂商 = 删依赖,零源码改动)。
pub struct UpstreamOAuthRegistration {
    pub provider: &'static dyn UpstreamOAuthProvider,
}

inventory::collect!(UpstreamOAuthRegistration);

/// 遍历全部已链接的上游 OAuth 提供方(底座按 `vendor()` 匹配,零厂商具名)。
pub fn upstream_oauth_registrations() -> impl Iterator<Item = &'static UpstreamOAuthRegistration> {
    inventory::iter::<UpstreamOAuthRegistration>()
}

// ─── COBALT_V1 D11(V351):驱动**自带**国际化资源 ──────────────────────────────
//
// 存在理由:驱动是**编译时集成**,其 `display_name`/`description`/`form_schema`
// 文案此前是编译期**中文常量**,语言切换靠**前端**以厂商名为键的词典
// (hermes-web 已退役的 `vendorLabels.ts` 的 `vendorI18n.names.<厂商>` /
// `vendorForm.<厂商>.<字段>.<part>`)—— 即「驱动自己的文案由前端负责」,与业主令⑪
// 「驱动自己的国际化由驱动负责」相反,且前端词典是「系统感知厂商名」的载体。
//
// 现态 = 驱动**自带**其多语资源(每厂商 crate 一份 `i18n.json`,`include_str!`
// 编译期嵌入),经本桩 `inventory` 自注册;`/admin/vendors` 按 `vendor` 名注入
// `i18n` 字段,前端按当前语种直取(未命中回落 manifest 原文)。底座零厂商字面量
// (FND-5 扩面),翻译内容与资源同源(声明 = 实现)。
//
// 资源形状(五语 `{zh,en,ja,ko,pt}`):
// `{ "<locale>": { "display_name"?: str, "description"?: str,
//    "form"?: { "<field>": { "label"?: str, "help"?: str, "placeholder"?: str,
//                            "section"?: str, "options"?: { "<value>": str } } } } }`
//
// 与 `UpstreamOAuthRegistration` 同族:各厂商经 inventory 增量自注册,其
// `MANIFEST` const **零改动**(未注册的厂商 = 无 i18n ⇒ 回落 manifest 原文)。
pub struct DriverI18n {
    /// 厂商名(与 `DriverManifest::name` 同源)
    pub vendor: &'static str,
    /// 五语 i18n 资源原始 JSON(编译期 `include_str!` 嵌入)
    pub json: &'static str,
}

inventory::collect!(DriverI18n);

/// 遍历全部已链接的驱动 i18n 资源(底座零厂商具名)。
pub fn driver_i18n_registrations() -> impl Iterator<Item = &'static DriverI18n> {
    inventory::iter::<DriverI18n>()
}

/// 按厂商名取该驱动的 i18n 资源(缺省 `None` = 该厂商未自带 i18n)。
pub fn driver_i18n(vendor: &str) -> Option<&'static str> {
    driver_i18n_registrations()
        .find(|r| r.vendor == vendor)
        .map(|r| r.json)
}

/// 渠道凭据(解密后明文)。空串语义:`api_key` 空 = 匿名上游(本地网关);
/// `base_url` 空 = 使用驱动默认接入点;`user_agent` 空 = 使用网关默认 UA。
#[derive(Debug, Clone, Default)]
pub struct ChannelCredential {
    pub base_url: String,
    pub api_key: String,
    /// 渠道自定义 User-Agent(HARDEN_V1 T1.4);空串 = 网关默认
    pub user_agent: String,
    /// RECTIFY_V3 D15:厂商表单答案(manifest key → answer;底座不感知具体键)
    pub vendor_config: serde_json::Value,
    /// CERASUS_V1 D2 → FOUNDRY_V1 D2:出站签名规格泛化(Hmac 三头档 ‖ Custom
    /// 厂商签名机);None = 既有 Bearer 语义不变。密钥单源于 `api_key`
    /// (不复制进规格,杜绝双源)。
    pub signing: Option<SigningSpec>,
    /// VANTAGE_V1 D3:厂商客户端信封(V14)—— 由 `prepare_credential` 从
    /// manifest 机械装配;协议 crate 据此应用请求体形状,零厂商名感知。
    pub envelope: Option<&'static ClientEnvelope>,
    /// FOUNDRY_V1 D3:厂商响应信封(声明自 manifest.response_envelope;
    /// `prepare_credential` 装配,协议层机械解包,零厂商名)。
    pub response_envelope: Option<&'static ResponseEnvelope>,
    /// BOHRIUM_V1 D5(令⑤,契约 §B1-4/V-BH4):凭据级出网代理 URL —— 仅当
    /// `DriverManifest.egress_proxy_allowed` 开启时由 `prepare_credential` 从
    /// `vendor_config.proxy_url` 校验晋升;声明位关闭的驱动恒 `None`(结构性
    /// 禁代理,opencode 指纹链的表达面)。消费 = 协议脚手架/目录腿经
    /// [`crate::proxy::client_for`] 取代理客户端;代理校验/构建失败 =
    /// `BuildRequest`(`proxy_misconfigured`)终止本次尝试,不回退直连(契约
    /// §B1-4.3);运行期代理不可达 = Transport 错误入既有故障转移。
    pub proxy_url: Option<String>,
}

/// BOHRIUM_V1 D5(令⑤):凭据级出网代理 URL 语法校验单源(写路径
/// `validate_config` 与调用期 `prepare_credential` 共用;协议白名单
/// http/https/socks5/vless + 主机/端口形状;`vless://` 形状单源由
/// `primitives::vless` 校验,由宿主回环 SOCKS5 桥承载)。
/// 返回归一化(trim)串;不校验可达性(运行期失败 = Transport 入故障转移)。
pub fn validate_proxy_url(raw: &str) -> Result<String, DriverError> {
    let trimmed = raw.trim();
    let url = reqwest::Url::parse(trimmed)
        .map_err(|_| DriverError::BuildRequest("proxy_url must be an absolute URL".into()))?;
    match url.scheme() {
        "http" | "https" | "socks5" => {}
        // OGANESSON_V1 T4(要求 1):VLESS 链接由宿主回环 SOCKS5 桥承载;链接
        // 形状校验单源 = `primitives::vless`(未知参数/缺失项显式拒绝)。
        "vless" => {
            hermes_core_primitives::vless::parse_vless_link(trimmed)
                .map_err(|e| DriverError::BuildRequest(format!("proxy_misconfigured: {e}")))?;
        }
        other => {
            return Err(DriverError::BuildRequest(format!(
                "proxy_url scheme '{other}' not supported (http | https | socks5 | vless)"
            )))
        }
    }
    if url.host_str().is_none() {
        return Err(DriverError::BuildRequest(
            "proxy_url requires a host".into(),
        ));
    }
    match url.port_or_known_default() {
        Some(p) if (1..=65535).contains(&p) => {}
        _ => {
            return Err(DriverError::BuildRequest(
                "proxy_url requires a valid port".into(),
            ))
        }
    }
    Ok(trimmed.to_string())
}

/// MEITNERIUM_V1 D1(M6/TG03):附加头通道的**转发头族禁运清单**(大小写不敏感)。
/// `vendor_config.headers` 是实例级任意键值头唯一出站开口;转发头混入即污染
/// 上游侧真实 IP 语义(冒充/伪造向量,TG03「禁止伪造」)。鉴权头走 `sign`
/// 单点、UA 走 `apply_user_agent` 单点,均不经此通道 ⇒ 该清单零误伤。
const FORBIDDEN_EXTRA_HEADERS: [&str; 3] = ["x-forwarded-for", "x-real-ip", "forwarded"];

fn is_forbidden_extra_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    FORBIDDEN_EXTRA_HEADERS.contains(&lower.as_str())
}

impl ChannelCredential {
    /// 渠道自定义 UA 非空时按请求替换 client 级默认 UA。
    /// 用 `insert` 而非 `header`(append 语义):同一请求不得出现两个 User-Agent。
    pub fn apply_user_agent(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        const MAX_UA_LEN: usize = 256;
        let ua = self.user_agent.trim();
        if ua.is_empty() || ua.len() > MAX_UA_LEN || ua.chars().any(char::is_control) {
            return builder;
        }
        builder.header(reqwest::header::USER_AGENT, ua)
    }

    /// CRAFT_V1 D1:内置 UA 兜底(仅当渠道 UA 为空时生效,实现
    /// "渠道 > 内置 > 全局默认" 优先级;调用方传 manifest.builtin_user_agent)。
    pub fn apply_default_user_agent(&mut self, builtin_ua: Option<&str>) {
        if self.user_agent.trim().is_empty() {
            if let Some(ua) = builtin_ua {
                self.user_agent = ua.to_string();
            }
        }
    }

    /// 通用附加头机制(RECTIFY_V3 D15):vendor_config.headers 对象逐项附加到
    /// 请求。vendor 驱动决定具体键值(如 OpenCode 匿名会话头),脚手架保持
    /// 协议纯净 —— 底座不感知任何厂商的键名语义。
    pub fn apply_extra_headers(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let Some(headers) = self
            .vendor_config
            .get("headers")
            .and_then(|h| h.as_object())
        else {
            return builder;
        };
        let mut b = builder;
        for (k, v) in headers {
            if is_forbidden_extra_header(k) {
                // MEITNERIUM_V1 D1(M6/TG03):转发头族禁经附加头通道出站 ——
                // 该通道是「实例级任意键值头」唯一开口,转发头混入即污染上游
                // 侧的真实 IP 语义(冒充/伪造向量)。fail-closed 跳过。
                continue;
            }
            if let Some(vs) = v.as_str() {
                b = b.header(k.as_str(), vs);
            }
        }
        b
    }

    /// CRAFT_V1 D4:`apply_extra_headers` 的 HeaderMap 形态 —— 供 `RequestBuilder
    /// .headers()` 链式收尾使用(语义与逐项 header 一致;同名覆盖)。
    /// vendor_config.headers 缺失时返回空 Map(零副作用)。
    pub fn extra_header_map(&self) -> reqwest::header::HeaderMap {
        let mut map = reqwest::header::HeaderMap::new();
        if let Some(headers) = self
            .vendor_config
            .get("headers")
            .and_then(|h| h.as_object())
        {
            for (k, v) in headers {
                if is_forbidden_extra_header(k) {
                    // MEITNERIUM_V1 D1(M6/TG03):与 `apply_extra_headers` 同闸
                    // (HeaderMap 形态共享同一防御,两形态零旁路)。
                    continue;
                }
                if let Some(vs) = v.as_str() {
                    if let (Ok(name), Ok(value)) = (
                        reqwest::header::HeaderName::try_from(k.as_str()),
                        reqwest::header::HeaderValue::try_from(vs),
                    ) {
                        map.insert(name, value);
                    }
                }
            }
        }
        map
    }

    /// CERASUS_V1 D2 → FOUNDRY_V1 D2:出站鉴权 + 字节整形**单点**(脚手架统一
    /// 唯一鉴权入口,FND-5)。
    ///
    /// - `signing: None` → [`RequestAuth::Bearer`](既有语义,与历史行为逐字节一致);
    /// - `SigningSpec::Hmac` → [`RequestAuth::Headers`](签名三头;**不得再发送
    ///   Authorization**,密钥即签名材料,不得重复外泄);
    /// - `SigningSpec::Custom` → 厂商签名机**就地改写上行字节**并产出头集
    ///   (COSY:body 三段编码 + 17 指纹头);产出 `endpoint_suffix` 时脚手架
    ///   须以 `authed_url` 为准(如 Qoder `Encode=1`)。
    ///
    /// `method` 大小写不敏感(内部归一大写);`query` 为不含 `?` 的原始串(无则空串);
    /// `url` = 实际请求全 URL(仅 Custom 档消费;Hmac 档签名用声明常量
    /// `signed_path`,与历史行为一致);`body` = **上行最终字节**(签名覆盖
    /// model 改写/include_usage 注入之后)。头值经 `HeaderValue::from_str`
    /// 预校验,非法值收敛为 `BuildRequest` 错误而非 builder panic。
    pub fn sign_outbound(
        &self,
        method: &str,
        url: &str,
        query: &str,
        body: Vec<u8>,
    ) -> Result<SignedOutbound, DriverError> {
        let Some(spec) = self.signing else {
            return Ok(SignedOutbound {
                body,
                auth: RequestAuth::Bearer(self.api_key.clone()),
                endpoint_suffix: None,
            });
        };
        match spec {
            SigningSpec::Hmac(s) => {
                let s = HmacRequestSigning::from(&s);
                // TG05/D2:取时钟收编全程序唯一取时钟点(签名时间戳 = epoch 秒;
                // 单源恒可读,旧 SystemTime 失败臂随 std 直取一并退役)
                let unix_seconds = hermes_core_primitives::time::now_epoch();
                let headers =
                    hmac_request_signature(&s, &self.api_key, method, query, &body, unix_seconds);
                for (name, value) in &headers {
                    reqwest::header::HeaderValue::from_str(value).map_err(|e| {
                        DriverError::BuildRequest(format!(
                            "invalid signing header value for '{name}': {e}"
                        ))
                    })?;
                }
                Ok(SignedOutbound {
                    body,
                    auth: RequestAuth::Headers(headers),
                    endpoint_suffix: None,
                })
            }
            SigningSpec::Custom(ctx) => {
                // FND-5:厂商签名机 = 厂商 crate 纯函数(声明 static 驱动);
                // 底座/协议层零厂商名。头值合法性由厂商函数自校验
                // (RequestAuth::Headers 构造点约定)。
                Ok((ctx.signer)(ctx.context, self, method, url, query, body)?)
            }
            SigningSpec::HuaweiSdkHmacSha256(h) => {
                let ak = self.vendor_config_str(h.ak_field).unwrap_or_default();
                let sk = self.vendor_config_str(h.sk_field).unwrap_or_default();
                let sts = h
                    .sts_field
                    .map(|f| self.vendor_config_str(f).unwrap_or_default());
                if ak.is_empty() || sk.is_empty() {
                    return Err(DriverError::BuildRequest(format!(
                        "huawei sdk signing requires '{}' and '{}' on the credential",
                        h.ak_field, h.sk_field
                    )));
                }
                let extra: Vec<(String, String)> = h
                    .extra_signed_headers
                    .iter()
                    .filter_map(|(name, field)| {
                        self.vendor_config_str(field)
                            .map(|v| ((*name).to_string(), v))
                    })
                    .collect();
                // TG05/D2:取时钟收编全程序唯一取时钟点(签名时间戳 = epoch 秒)
                let unix_seconds = hermes_core_primitives::time::now_epoch();
                let headers = huawei_sdk_hmac_sha256_signature(
                    &h,
                    &ak,
                    &sk,
                    sts.as_deref(),
                    method,
                    url,
                    query,
                    &body,
                    &extra,
                    unix_seconds,
                );
                for (name, value) in &headers {
                    reqwest::header::HeaderValue::from_str(value).map_err(|e| {
                        DriverError::BuildRequest(format!(
                            "invalid signing header value for '{name}': {e}"
                        ))
                    })?;
                }
                Ok(SignedOutbound {
                    body,
                    auth: RequestAuth::Headers(headers),
                    endpoint_suffix: None,
                })
            }
            SigningSpec::AccountHmacSha1(a) => {
                let ak = self.vendor_config_str(a.ak_field).unwrap_or_default();
                let sk = self.vendor_config_str(a.sk_field).unwrap_or_default();
                if ak.is_empty() || sk.is_empty() {
                    return Err(DriverError::BuildRequest(format!(
                        "account hmac signing requires '{}' and '{}' on the credential",
                        a.ak_field, a.sk_field
                    )));
                }
                // TG05/D2:取时钟收编全程序唯一取时钟点(签名时间戳 = epoch 秒)
                let unix_seconds = hermes_core_primitives::time::now_epoch();
                let date = hermes_core_primitives::time::format_rfc1123_utc(unix_seconds);
                let nonce = uuid::Uuid::new_v4().simple().to_string();
                let content_type = "application/json";
                // Content-MD5:空体为空串(不是空串的 MD5 —— 参考实现 loomy-sign.ts:40-43)
                let content_md5 = if body.is_empty() {
                    String::new()
                } else {
                    use base64::Engine;
                    use md5::{Digest, Md5};
                    base64::engine::general_purpose::STANDARD.encode(Md5::digest(&body))
                };
                let (_, path) = url_host_and_path(url);
                let authorization = account_hmac_sha1_signature(
                    a.scheme,
                    &ak,
                    &sk,
                    method,
                    &path,
                    query,
                    &content_md5,
                    content_type,
                    &date,
                    &nonce,
                );
                let mut headers = vec![
                    ("Date".to_string(), date),
                    ("Nonce".to_string(), nonce),
                    ("Content-Type".to_string(), content_type.to_string()),
                ];
                if !content_md5.is_empty() {
                    headers.push(("Content-MD5".to_string(), content_md5));
                }
                headers.push(("Authorization".to_string(), authorization));
                for (name, value) in &headers {
                    reqwest::header::HeaderValue::from_str(value).map_err(|e| {
                        DriverError::BuildRequest(format!(
                            "invalid signing header value for '{name}': {e}"
                        ))
                    })?;
                }
                Ok(SignedOutbound {
                    body,
                    auth: RequestAuth::Headers(headers),
                    endpoint_suffix: None,
                })
            }
        }
    }

    /// COPPER_V1 D2:按声明键名从凭据 `vendor_config` 读一个字符串材料
    /// (签名密钥材料的唯一取用点;OAuth 铸造行的 `oauth_meta` 已在装配期并入)。
    pub fn vendor_config_str(&self, field: &str) -> Option<String> {
        self.vendor_config
            .get(field)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// FOUNDRY_V1 D3:响应信封机械解包(manifest.response_envelope 声明驱动)。
    /// `{flag:true, unwrap_key:{...}}` ⇒ 返回 `unwrap_key` 内对象;其余形态
    /// 原样返回(未声明 = 零改写,反向不变)。
    pub fn unwrap_response_envelope(&self, mut v: serde_json::Value) -> serde_json::Value {
        let Some(env) = self.response_envelope else {
            return v;
        };
        // flag 声明时须为 true 才解包;None = 无条件(纯 unwrap_key 提取)
        if let Some(flag) = env.flag {
            if v.get(flag).and_then(serde_json::Value::as_bool) != Some(true) {
                return v;
            }
        }
        match v.get_mut(env.unwrap_key) {
            Some(inner) if inner.is_object() => std::mem::replace(inner, serde_json::Value::Null),
            _ => v,
        }
    }

    /// FOUNDRY_V1 D2:流式帧信封解包(声明 `stream_field` 时生效)。委托给
    /// [`unwrap_stream_line_with`](standalone,供 `'static` 流闭包直接捕获)。
    pub fn unwrap_stream_line(&self, line: Vec<u8>) -> Vec<u8> {
        unwrap_stream_line_with(self.response_envelope.and_then(|e| e.stream_field), line)
    }

    /// FOUNDRY D2:解析流式帧的**内层** JSON(信封解包后),供 usage 旁路读取。
    /// 未声明 stream_field = 直接解析载荷本身。委托 [`stream_frame_value_with`]。
    pub fn stream_frame_inner(&self, payload: &str) -> Option<serde_json::Value> {
        stream_frame_value_with(self.response_envelope.and_then(|e| e.stream_field), payload)
    }
}

/// FOUNDRY D2:`stream_field` 承载 SSE 帧内层字段(Qoder `{statusCodeValue,
/// body}` 的 "body")时的**行解包**(standalone;入参仅 `'static` 片段,可被
/// 流闭包捕获)。None = 原样返回(零改写)。
pub fn unwrap_stream_line_with(field: Option<&str>, line: Vec<u8>) -> Vec<u8> {
    let Some(field) = field.filter(|f| !f.is_empty()) else {
        return line;
    };
    let text = match std::str::from_utf8(&line) {
        Ok(t) => t.to_string(),
        Err(_) => return line,
    };
    let idx = match text.find("data:") {
        Some(i) => i,
        None => return line,
    };
    let payload_start = idx + "data:".len();
    let payload = text[payload_start..].trim();
    let trailing: String = text
        .chars()
        .rev()
        .take_while(|c| *c == '\n' || *c == '\r')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let inner: serde_json::Value = match serde_json::from_str(payload) {
        Ok(v) => v,
        Err(_) => return line,
    };
    let rewritten = match inner.get(field).and_then(serde_json::Value::as_str) {
        Some(s) => s,
        None => return line,
    };
    let mut out = String::with_capacity(payload_start + rewritten.len() + trailing.len() + 1);
    out.push_str(&text[..payload_start]);
    out.push(' ');
    out.push_str(rewritten);
    out.push_str(&trailing);
    out.into_bytes()
}

/// FOUNDRY D2:按 `stream_field` 解析帧内层 JSON。None = 直接解析载荷本身。
pub fn stream_frame_value_with(field: Option<&str>, payload: &str) -> Option<serde_json::Value> {
    let outer: serde_json::Value = serde_json::from_str(payload).ok()?;
    match field.filter(|f| !f.is_empty()) {
        Some(f) => {
            let inner = outer.get(f)?.as_str()?;
            serde_json::from_str(inner).ok()
        }
        None => Some(outer),
    }
}

/// FOUNDRY D2:[`ChannelCredential::sign_outbound`] 产物 —— 鉴权材料 + **最终
/// 上行字节**(Custom 档可改写)+ 可选 URL 后缀(`?a=b`/`&a=b` 原样串)。
#[derive(Debug)]
pub struct SignedOutbound {
    pub body: Vec<u8>,
    pub auth: RequestAuth,
    pub endpoint_suffix: Option<&'static str>,
}

impl SignedOutbound {
    /// 应用 URL 后缀(空 query 端点专用;Custom 签名机声明的 `Encode=1` 类)。
    pub fn authed_url(&self, url: &str) -> String {
        match self.endpoint_suffix {
            Some(s) if !s.is_empty() => format!("{url}{s}"),
            _ => url.to_string(),
        }
    }
}

/// CERASUS_V1 D2:请求级 HMAC 出站签名规格(数据驱动,零厂商名感知)。
///
/// 规范消息(v1 冻结,六段以 `\n` 连接):
/// `METHOD大写 | signed_path | query | client_id | timestamp(秒) | body`,
/// HMAC-SHA256 小写十六进制。头名由规格声明,脚手架零厂商拼写感知;
/// `signed_path` 必须与上行路径拼写逐字节一致(服务端按收到的路径验签)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HmacRequestSigning {
    /// 签名客户端标识(非机密,通常为上游客户端产品名)
    pub client_id: String,
    /// 参与签名的路径常量(如 "/chat/completions")
    pub signed_path: &'static str,
    pub client_id_header: &'static str,
    pub timestamp_header: &'static str,
    pub signature_header: &'static str,
}

/// 出站鉴权材料([`ChannelCredential::sign_outbound`] 的产物;调用方 apply 一次)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestAuth {
    /// 既有 Bearer 语义(默认;`Authorization: Bearer <api_key>`)
    Bearer(String),
    /// 请求级签名头集(签名模式;**禁止再叠加 Authorization**)
    Headers(Vec<(String, String)>),
}

impl RequestAuth {
    /// 将鉴权材料应用到请求 builder(Bearer 或逐项注入签名头)。
    pub fn apply(self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self {
            RequestAuth::Bearer(key) => builder.bearer_auth(key),
            RequestAuth::Headers(headers) => {
                let mut b = builder;
                for (name, value) in headers {
                    b = b.header(name, value);
                }
                b
            }
        }
    }
}

/// CERASUS_V1 D2:规范 HMAC-SHA256 请求签名(纯函数,无 reqwest 依赖;
/// 参考实现与向量见 TASK_DOC_CERASUS_V1 附录 B/D9)。
pub fn hmac_request_signature(
    spec: &HmacRequestSigning,
    secret: &str,
    method: &str,
    query: &str,
    body: &[u8],
    // TG05/D2:epoch 全仓恒 i64(u64 纪元属单位混用面)
    unix_seconds: i64,
) -> Vec<(String, String)> {
    use hmac::{Hmac, KeyInit, Mac};
    type HmacSha256 = Hmac<sha2::Sha256>;
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC-SHA256 accepts any key length");
    let timestamp = unix_seconds.to_string();
    mac.update(method.to_uppercase().as_bytes());
    mac.update(b"\n");
    mac.update(spec.signed_path.as_bytes());
    mac.update(b"\n");
    mac.update(query.as_bytes());
    mac.update(b"\n");
    mac.update(spec.client_id.as_bytes());
    mac.update(b"\n");
    mac.update(timestamp.as_bytes());
    mac.update(b"\n");
    mac.update(body);
    let signature = hex::encode(mac.finalize().into_bytes());
    vec![
        (spec.client_id_header.to_string(), spec.client_id.clone()),
        (spec.timestamp_header.to_string(), timestamp),
        (spec.signature_header.to_string(), signature),
    ]
}

/// COPPER_V1 D2:URL → `(host, path)` 最小解析(签名机专用;只认 `scheme://` 之后
/// 到首个 `/`/`?` 之间的 host 与 `/` 起始的 path,不引 URL 解析依赖)。
fn url_host_and_path(url: &str) -> (String, String) {
    let rest = match url.find("://") {
        Some(i) => &url[i + 3..],
        None => url,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].to_string();
    let path = match rest[end..].find(['?', '#']) {
        Some(q) => &rest[end..end + q],
        None => &rest[end..],
    };
    (host, path.to_string())
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

/// COPPER_V1 D2:**华为云 SDK-HMAC-SHA256** 请求签名(纯函数,零 reqwest)。
///
/// 规范请求(四段 + 空行分隔,与参考实现 `sign.ts:38-64` 逐字节对齐):
/// ```text
/// METHOD
/// {uri 强制以 / 收尾}
/// {query 不含 ?}
/// {小写签名头行,按名升序,"k:v" 以 \n 连接}
///                       ← 此处空行
/// {SignedHeaders 以 ; 连接}
/// {sha256hex(body)}
/// ```
/// `stringToSign = "SDK-HMAC-SHA256\n{dateStamp}\n{sha256hex(canonicalRequest)}"`,
/// `signature = hex(HMAC-SHA256(sk, stringToSign))`,
/// `Authorization: SDK-HMAC-SHA256 Access={ak},SignedHeaders={sorted;k;list},Signature={sig}`。
///
/// **参与签名的头**(名升序):`host` · `x-sdk-date` · `x-sdk-content-sha256` ·
/// `x-security-token`(有 STS 时) · `content-type`(非 GET) · `extra_signed`
/// (如 CodeArts `maas_type`,**必须与签名同批重发**)。`host` 只参与签名不返回
/// (运行时按 URL 重生成 —— 参考实现同律)。`Agent-Type` 类后置头**不得**进本表。
///
/// 返回的头集即「必须随请求发出的头」(签名头 + Authorization + extra 原样)。
#[allow(clippy::too_many_arguments)]
pub fn huawei_sdk_hmac_sha256_signature(
    spec: &HuaweiSdkSigning,
    ak: &str,
    sk: &str,
    sts: Option<&str>,
    method: &str,
    url: &str,
    query: &str,
    body: &[u8],
    extra_signed: &[(String, String)],
    // TG05/D2:epoch 全仓恒 i64
    unix_seconds: i64,
) -> Vec<(String, String)> {
    use std::collections::BTreeMap;
    let (host, mut path) = url_host_and_path(url);
    if !path.ends_with('/') {
        path.push('/');
    }
    let date_stamp = hermes_core_primitives::time::format_compact_utc(unix_seconds);
    let payload_hash = sha256_hex(body);

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    headers.insert("host".into(), host);
    headers.insert("x-sdk-date".into(), date_stamp.clone());
    headers.insert("x-sdk-content-sha256".into(), payload_hash.clone());
    if let Some(t) = sts {
        // 参考实现 `sign.ts` 恒设该头(**含空串**)⇒ 声明了 sts_field 就必须参与签名
        headers.insert("x-security-token".into(), t.to_string());
    }
    if !method.eq_ignore_ascii_case("GET") {
        headers.insert("content-type".into(), "application/json".into());
    }
    for (name, value) in extra_signed {
        headers.insert(name.to_ascii_lowercase(), value.clone());
    }
    let _ = spec; // 键名解析在 sign_outbound 侧完成(此处只做纯密码学)

    let canonical_headers = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}", v.trim()))
        .collect::<Vec<_>>()
        .join("\n");
    let signed_headers = headers.keys().cloned().collect::<Vec<_>>().join(";");
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n\n{}\n{}",
        method.to_uppercase(),
        path,
        query,
        canonical_headers,
        signed_headers,
        payload_hash
    );
    let string_to_sign = format!(
        "SDK-HMAC-SHA256\n{date_stamp}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(sk.as_bytes())
        .expect("HMAC-SHA256 accepts any key length");
    mac.update(string_to_sign.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    let mut out: Vec<(String, String)> = headers
        .into_iter()
        // host 由运行时按 URL 重生成(参考实现 sign.ts:345-347 同律)
        .filter(|(k, _)| k != "host")
        .collect();
    for (name, value) in extra_signed {
        // extra 头必须与签名同批重发(名保持声明拼写)
        if !out.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
            out.push((name.clone(), value.clone()));
        }
    }
    out.push((
        "Authorization".into(),
        format!("SDK-HMAC-SHA256 Access={ak},SignedHeaders={signed_headers},Signature={signature}"),
    ));
    out
}

/// COPPER_V1 D2:**HMAC-SHA1 account 腿**签名(纯函数;Loomy CAccount 先例)。
///
/// 规范串九段 `\n` 连接(METHOD / ESCAPED_PATH / ESCAPED_QUERY / Content-MD5 /
/// Content-Type / Date / Nonce / SignedHeaders(恒空) / CanonicalizedHeaders(恒空))
/// ⇒ **以 `\n\n` 收尾**;`Content-MD5` 空体为空串(不是空串的 MD5)。
/// `signature = base64(HMAC-SHA1(sk, stringToSign))`,
/// `Authorization: {scheme} {ak}:{signature}`。
///
/// 路径/查询的 RFC3986 转义由调用方(驱动)完成 —— 本函数只做**纯密码学**,
/// 不引 URL 编码依赖(trait crate 禁膨胀)。
#[allow(clippy::too_many_arguments)]
pub fn account_hmac_sha1_signature(
    scheme: &str,
    ak: &str,
    sk: &str,
    method: &str,
    escaped_path: &str,
    escaped_query: &str,
    content_md5: &str,
    content_type: &str,
    date: &str,
    nonce: &str,
) -> String {
    use base64::Engine;
    let string_to_sign = [
        method.to_uppercase(),
        escaped_path.to_string(),
        escaped_query.to_string(),
        content_md5.to_string(),
        content_type.to_string(),
        date.to_string(),
        nonce.to_string(),
        String::new(),
        String::new(),
    ]
    .join("\n");
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac =
        Hmac::<sha1::Sha1>::new_from_slice(sk.as_bytes()).expect("HMAC accepts any key length");
    mac.update(string_to_sign.as_bytes());
    let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    format!("{scheme} {ak}:{signature}")
}

/// COPPER_V1 D6(不变量 V323):目录**解析器**档位闭集。
///
/// 参考实现 12 家渠道的目录形态各异(远端单源 / 两源并集 / 对象非数组 / 免鉴权
/// recommended / models.dev 求交 / 纯静态)。解析器只认**形状**,不认厂商 ——
/// 形状之外的语义(免费判据)由 [`FreeCriteria`] 单独声明。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogParser {
    /// OpenAI 兼容 `{"data":[{id,…}]}`(既有单源 [`catalog_entry_from_openai_json`])
    OpenAiData,
    /// 裸数组 `[{id,…}]`
    BareArray,
    /// 对象字典 `{"<id>":{…}}`(zcode `client/configs.builtinModels` 先例)
    ObjectMap,
    /// FRANCIUM_V1 D10/D9:商汤小浣熊 `data.categories[type=chat].models`
    /// (嵌套分类;展示名含生效倍率/免费标记)。
    RaccoonCategories,
    /// Gemini 官方 `GET /v1beta/models`:顶层 `models[]`,`name` 形如
    /// `models/gemini-2.0-flash`(剥离前缀后作 wire 锚);仅保留声明
    /// `generateContent` 的条目。
    GeminiModels,
}

/// COPPER_V1 D6:免费判据(声明式;**免费语义必须显式声明**,禁猜)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FreeCriteria {
    /// `pricing.prompt == 0 ∧ pricing.completion == 0`(OpenCode 口径,参考实现实测)
    ZeroInputAndOutput,
    /// `cost.input == 0`(历史单侧口径)
    ZeroInput,
    /// 对象布尔位为 true(如 `isFree`),键名声明
    BoolFlag { field: &'static str },
    /// 数值位为 0(如 qoder `price_factor == 0`),键名声明
    ZeroNumber { field: &'static str },
}

impl FreeCriteria {
    /// 单条目录项是否满足免费判据(纯函数;缺字段 = 不满足,宁缺毋造)。
    pub fn accepts(self, entry: &serde_json::Value) -> bool {
        match self {
            FreeCriteria::ZeroInputAndOutput => {
                let z = |k: &str| {
                    entry
                        .get("pricing")
                        .and_then(|p| p.get(k))
                        .and_then(catalog_positive_f64)
                        .is_none()
                };
                z("prompt") && z("completion")
            }
            FreeCriteria::ZeroInput => entry
                .get("cost")
                .and_then(|c| c.get("input"))
                .and_then(catalog_positive_f64)
                .is_none(),
            FreeCriteria::BoolFlag { field } => {
                entry.get(field).and_then(serde_json::Value::as_bool) == Some(true)
            }
            FreeCriteria::ZeroNumber { field } => {
                entry.get(field).and_then(catalog_positive_f64).is_none()
            }
        }
    }
}

/// RADON_V1 D1(令①;ADR-RD-09):目录腿 HTTP 方法闭集。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogMethod {
    Get,
    Post,
}

/// RADON_V1 D1:目录响应外形(解析器之前的机械解包位)。
///
/// `Direct` = 响应体即条目容器(旧三字段行为,逐字节等值);
/// `Wrapped { key }` = 条目容器住在具名顶层字段内(如 `{ "data": { "models": [] } }`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogShape {
    Direct,
    Wrapped { key: &'static str },
}

/// RADON_V1 D1:目录分页声明(游标 / 页码;`None` = 单页)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CatalogPagination {
    None,
    /// 游标分页:请求携 `cursor_field`(query 或 POST body),响应 `next_field`
    /// 非空即继续;`max_pages` 为安全上界;`more_field` 非空时以该布尔位为准
    /// (Anthropic `has_more` = false 即止,避免把恒存的 `last_id` 当下一页)。
    Cursor {
        cursor_field: &'static str,
        next_field: &'static str,
        more_field: Option<&'static str>,
        max_pages: u32,
    },
    /// 页码分页:请求携 `page_param` / `size_param`,页大小 `page_size`。
    Page {
        page_param: &'static str,
        size_param: &'static str,
        page_size: u32,
        max_pages: u32,
    },
}

impl CatalogPagination {
    pub fn max_pages(self) -> u32 {
        match self {
            Self::None => 1,
            Self::Cursor { max_pages, .. } | Self::Page { max_pages, .. } => max_pages.max(1),
        }
    }
}

/// COPPER_V1 D6:厂商**目录腿**声明(端点 + 解析器 + 免费判据)。
///
/// **诚实纪律(V323)**:无目录端点的厂商必须 `capabilities().list_models=false`
/// 并让 `catalog()` 返回 `None` ⇒ 底座 409 `catalog_unsupported`;**禁**用内置
/// 静态清单伪装支持(内置快照先例)。`fallback` 仅供**离线兜底**且必须显式声明,
/// 不得作为「假装有目录」的替代品。
///
/// RADON_V1 D1(令①;RD-12/RD-13):三字段扩为七字段 —— `method`/`body`/
/// `shape`/`pagination`/`paid_visible` 让 POST 体、游标分页与付费档可见性
/// 都能被声明;旧三字段构造经 [`CatalogSpec::new`] 等值(零行为漂移)。
/// 目录腿鉴权档(声明式;缺省 = 凭据既有 `sign_outbound` 单点)。
///
/// 官方目录端点并不都接受 Bearer:Anthropic 要 `x-api-key`,Gemini 要
/// `x-goog-api-key`。档位只声明**头名**,密钥仍取自 `ChannelCredential.api_key`,
/// 不复制第二份凭据材料。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogAuth {
    /// 既有路径:`ChannelCredential::sign_outbound` 产物(Bearer / 签名族)。
    Credential,
    /// `x-api-key: <api_key>`(Anthropic 官方目录)。
    XApiKey,
    /// `x-goog-api-key: <api_key>`(Gemini 官方目录)。
    XGoogApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogSpec {
    /// 目录端点:以 `/` 开头 = 相对渠道 base_url;`http` 开头 = 绝对 URL
    /// (免鉴权第三方源,如 models.dev)。
    pub endpoint: &'static str,
    pub parser: CatalogParser,
    /// 免费判据(None = 不筛,返回全量)
    pub free_filter: Option<FreeCriteria>,
    /// 请求方法(缺省 GET = 旧行为)
    pub method: CatalogMethod,
    /// POST 请求体(JSON 文本;None = 无 body)
    pub body: Option<&'static str>,
    /// 响应外形(缺省 Direct = 旧行为)
    pub shape: CatalogShape,
    /// 分页声明(缺省 None = 单页)
    pub pagination: CatalogPagination,
    /// 付费档是否可见(false = 只保留免费档,与 `free_filter` 合取)
    pub paid_visible: bool,
    /// 鉴权档(缺省 = 凭据既有签名路径)
    pub auth: CatalogAuth,
    /// 附加静态头(如 Anthropic `anthropic-version`;缺省空)
    pub headers: &'static [(&'static str, &'static str)],
}

impl CatalogSpec {
    /// 旧三字段构造(等值语义:GET / 无 body / Direct / 单页 / 付费可见 /
    /// 凭据签名 / 零附加头)。
    pub const fn new(
        endpoint: &'static str,
        parser: CatalogParser,
        free_filter: Option<FreeCriteria>,
    ) -> Self {
        Self {
            endpoint,
            parser,
            free_filter,
            method: CatalogMethod::Get,
            body: None,
            shape: CatalogShape::Direct,
            pagination: CatalogPagination::None,
            paid_visible: true,
            auth: CatalogAuth::Credential,
            headers: &[],
        }
    }

    /// 声明目录鉴权档。
    pub const fn auth(mut self, auth: CatalogAuth) -> Self {
        self.auth = auth;
        self
    }

    /// 声明目录附加静态头。
    pub const fn headers(mut self, headers: &'static [(&'static str, &'static str)]) -> Self {
        self.headers = headers;
        self
    }

    /// 声明 POST 目录腿。
    pub const fn post(mut self, body: &'static str) -> Self {
        self.method = CatalogMethod::Post;
        self.body = Some(body);
        self
    }

    /// 声明响应解包外形。
    pub const fn shape(mut self, shape: CatalogShape) -> Self {
        self.shape = shape;
        self
    }

    /// 声明分页。
    pub const fn pagination(mut self, pagination: CatalogPagination) -> Self {
        self.pagination = pagination;
        self
    }

    /// 声明付费档可见性。
    pub const fn paid_visible(mut self, visible: bool) -> Self {
        self.paid_visible = visible;
        self
    }
}

/// RADON_V1 D1:目录来源判别位(管理端/负控可见;`BuiltinSnapshot` = 驱动内嵌
/// 静态清单,必须与 `catalog_snapshot()` 声明一致)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogSource {
    /// 远端目录端点(`catalog()`)
    Endpoint,
    /// 厂商私有形状(驱动覆写 `list_models`;`catalog_bespoke() = true`)
    Bespoke,
    /// 驱动内嵌静态清单(`catalog_snapshot()`)
    BuiltinSnapshot,
    /// 无目录能力
    Unsupported,
}

/// RADON_V1 D1:目录拉取结果 + `truncated` 事实(达到 `max_pages` 仍有下一页
/// ⇒ 调用方/管理端可见「目录未取全」,不再静默截断)。
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogFetch {
    pub models: Vec<UpstreamModel>,
    pub truncated: bool,
}

/// FRANCIUM_V1 D9/D10:小浣熊目录条目 → 通用条目(展示名含倍率;None = 无 id)。
fn raccoon_entry(e: &serde_json::Value) -> Option<UpstreamModel> {
    // TENNESSINE_V1(2026-11-07 实测取证):上游目录条目已无 `id` 字段,wire id 迁
    // `model_name`(`name` 与之同值;旧形状 `id` 保持兼容);context/max_tokens 迁
    // `params` 子对象(顶层键旧形状兼容)。
    let id = ["model_name", "id", "name"]
        .iter()
        .find_map(|k| e.get(*k).and_then(serde_json::Value::as_str))?
        .trim();
    if id.is_empty() {
        return None;
    }
    let base = ["name", "model_name"]
        .iter()
        .find_map(|k| e.get(*k).and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let eff = e
        .get("billing_effective_multiplier")
        .and_then(serde_json::Value::as_f64);
    let orig = e
        .get("billing_original_multiplier")
        .and_then(serde_json::Value::as_f64);
    let display = match eff {
        Some(0.0) => format!("{base} · 免费"),
        Some(v) if orig.is_some_and(|o| (o - v).abs() > f64::EPSILON) => {
            format!("{base} · x{}→x{}", orig.unwrap_or(v), v)
        }
        Some(v) => format!("{base} · x{v}"),
        None => base.to_string(),
    };
    let params = e.get("params");
    let int = |keys: &[&str]| -> Option<i64> {
        keys.iter()
            .find_map(|k| e.get(*k).and_then(serde_json::Value::as_i64))
            .or_else(|| {
                params.and_then(|p| {
                    keys.iter()
                        .find_map(|k| p.get(k).and_then(serde_json::Value::as_i64))
                })
            })
    };
    Some(UpstreamModel {
        name: id.to_string(),
        display_name: Some(display),
        context_window: int(&["context_window", "context_length", "context"]),
        max_output_tokens: int(&["max_tokens", "max_output_tokens"]),
        supports_image: e.get("supports_image").and_then(serde_json::Value::as_bool),
        reasoning: e.get("reasoning").and_then(serde_json::Value::as_bool),
        price_input_per_1m_usd: None,
        price_output_per_1m_usd: None,
    })
}

/// COPPER_V1 D6:按声明解析器把上游目录体解析为条目集(纯函数)。
/// `free` 非空 ⇒ 只保留满足判据的条目(与解析同点,单源)。
pub fn catalog_models_from_json(
    parser: CatalogParser,
    body: &serde_json::Value,
    free: Option<FreeCriteria>,
) -> Vec<UpstreamModel> {
    let entries: Vec<&serde_json::Value> = match parser {
        CatalogParser::OpenAiData => body
            .get("data")
            .and_then(serde_json::Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default(),
        CatalogParser::BareArray => body
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default(),
        CatalogParser::ObjectMap => body
            .as_object()
            .map(|o| o.values().collect())
            .unwrap_or_default(),
        CatalogParser::RaccoonCategories => body
            .get("data")
            .and_then(|d| d.get("categories"))
            .and_then(serde_json::Value::as_array)
            .and_then(|cats| {
                cats.iter()
                    .find(|c| c.get("type").and_then(serde_json::Value::as_str) == Some("chat"))
            })
            .and_then(|c| c.get("models"))
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter(|m| {
                        m.get("visible").and_then(serde_json::Value::as_bool) != Some(false)
                    })
                    .collect()
            })
            .unwrap_or_default(),
        CatalogParser::GeminiModels => body
            .get("models")
            .and_then(serde_json::Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default(),
    };
    if parser == CatalogParser::RaccoonCategories {
        return entries.into_iter().filter_map(raccoon_entry).collect();
    }
    if parser == CatalogParser::GeminiModels {
        return entries
            .into_iter()
            .filter(|e| {
                e.get("supportedGenerationMethods")
                    .and_then(serde_json::Value::as_array)
                    .is_none_or(|methods| {
                        methods
                            .iter()
                            .any(|m| m.as_str() == Some("generateContent"))
                    })
            })
            .filter_map(gemini_catalog_entry)
            .collect();
    }
    entries
        .into_iter()
        .filter(|e| free.is_none_or(|f| f.accepts(e)))
        .filter_map(catalog_entry_from_openai_json)
        .collect()
}

/// Gemini 官方目录条目:`name` = `models/<wire id>`,`displayName` /
/// `inputTokenLimit` / `outputTokenLimit` 有则采信,缺则 None(宁缺毋造)。
fn gemini_catalog_entry(entry: &serde_json::Value) -> Option<UpstreamModel> {
    let raw = entry.get("name").and_then(serde_json::Value::as_str)?;
    let name = raw.strip_prefix("models/").unwrap_or(raw).trim();
    if name.is_empty() {
        return None;
    }
    let mut model = UpstreamModel::bare(name);
    model.display_name = entry
        .get("displayName")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let positive = |key: &str| {
        entry
            .get(key)
            .and_then(serde_json::Value::as_i64)
            .filter(|n| *n > 0)
    };
    model.context_window = positive("inputTokenLimit");
    model.max_output_tokens = positive("outputTokenLimit");
    Some(model)
}

/// COPPER_V1 D6:按 [`CatalogSpec`] 声明机械拉取目录(端点/鉴权/解析/免费判据
/// 全在声明里;驱动 `list_models` 只需一行调用)。
///
/// 鉴权走 [`ChannelCredential::sign_outbound`] 单点(签名族全部档位同径),
/// UA/附加头走既有装配面 —— 与推理腿**同一套出站纪律**,零第二实现。
///
/// RADON_V1 D1:支持 POST body、游标/页码分页与响应解包;`GET` + 三字段
/// 旧构造的行为逐字节等值(单页、无 body、Direct)。
pub async fn fetch_catalog(
    client: &reqwest::Client,
    base_url: &str,
    spec: &CatalogSpec,
    credential: &ChannelCredential,
    policy: &OutboundPolicy,
) -> Result<Vec<UpstreamModel>, DriverError> {
    Ok(
        fetch_catalog_page(client, base_url, spec, credential, policy)
            .await?
            .models,
    )
}

/// RADON_V1 D1:目录拉取完整结果(含 `truncated` 事实)。
pub async fn fetch_catalog_page(
    client: &reqwest::Client,
    base_url: &str,
    spec: &CatalogSpec,
    credential: &ChannelCredential,
    policy: &OutboundPolicy,
) -> Result<CatalogFetch, DriverError> {
    let max_pages = spec.pagination.max_pages();
    let mut models: Vec<UpstreamModel> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut truncated = false;
    for page in 0..max_pages {
        let (url, body_bytes) = catalog_request(base_url, spec, page, cursor.as_deref())?;
        // 目录鉴权档:Credential = 既有签名单点;官方头档只借 api_key 值,
        // 不复制凭据,也不叠加 Bearer。
        let signed = match spec.auth {
            CatalogAuth::Credential => Some(credential.sign_outbound(
                match spec.method {
                    CatalogMethod::Get => "GET",
                    CatalogMethod::Post => "POST",
                },
                &url,
                "",
                body_bytes.clone(),
            )?),
            CatalogAuth::XApiKey | CatalogAuth::XGoogApiKey => None,
        };
        let request_url = signed
            .as_ref()
            .map_or_else(|| url.clone(), |signed| signed.authed_url(&url));
        let request_body = signed
            .as_ref()
            .map_or_else(|| body_bytes.clone(), |signed| signed.body.clone());
        let mut req = match spec.method {
            CatalogMethod::Get => client.get(request_url),
            CatalogMethod::Post => client
                .post(request_url)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(request_body),
        }
        .timeout(policy.list)
        .header(reqwest::header::ACCEPT, "application/json");
        req = credential.apply_extra_headers(req);
        req = credential.apply_user_agent(req);
        if let Some(signed) = signed {
            req = signed.auth.apply(req);
        } else {
            let header = match spec.auth {
                CatalogAuth::XApiKey => "x-api-key",
                CatalogAuth::XGoogApiKey => "x-goog-api-key",
                CatalogAuth::Credential => unreachable!("credential auth builds SignedOutbound"),
            };
            let value =
                reqwest::header::HeaderValue::from_str(&credential.api_key).map_err(|e| {
                    DriverError::BuildRequest(format!("invalid catalog auth header value: {e}"))
                })?;
            req = req.header(header, value);
        }
        for (name, value) in spec.headers {
            req = req.header(*name, *value);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| DriverError::Transport(format!("catalog request failed: {e}")))?;
        let status = resp.status();
        // UNQUADPENTIUM_V1 令⑦:上游响应体限额读取(内存放大攻击面收口)。
        let bytes = read_capped_body(resp).await?;
        if !status.is_success() {
            return Err(DriverError::Upstream {
                status: status.as_u16(),
                message: format!("upstream catalog returned HTTP {}", status.as_u16()),
                error_type: "api_error".into(),
                param: None,
                code: Some("upstream_catalog_unavailable".into()),
                raw_error: None,
                request_id: None,
                retry_after: None,
            });
        }
        let body: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| DriverError::ParseResponse(format!("catalog body is not JSON: {e}")))?;
        let free = catalog_effective_free(spec);
        models.extend(catalog_models_from_shape(
            spec.shape,
            spec.parser,
            &body,
            free,
        ));
        match spec.pagination {
            CatalogPagination::None => break,
            CatalogPagination::Cursor {
                next_field,
                more_field,
                ..
            } => {
                // Anthropic `last_id` 恒存在;以 `has_more=false` 止页,避免重复拉页。
                if !catalog_more_available(&body, more_field) {
                    break;
                }
                let next = json_path(&body, next_field)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                match next {
                    Some(n) => cursor = Some(n),
                    None => break,
                }
            }
            CatalogPagination::Page { page_size, .. } => {
                // 页码分页:本页不足 page_size ⇒ 已到末页
                let page_len =
                    catalog_models_from_shape(spec.shape, spec.parser, &body, None).len();
                if page_len < page_size as usize {
                    break;
                }
                if page + 1 == max_pages {
                    truncated = true;
                }
            }
        }
        if matches!(spec.pagination, CatalogPagination::Cursor { .. })
            && page + 1 == max_pages
            && cursor.is_some()
        {
            truncated = true;
        }
    }
    Ok(CatalogFetch { models, truncated })
}

/// 目录请求 URL 与 POST body(分页参数注入点;GET 走 query、POST 走 body)。
fn catalog_request(
    base_url: &str,
    spec: &CatalogSpec,
    page: u32,
    cursor: Option<&str>,
) -> Result<(String, Vec<u8>), DriverError> {
    let base = if spec.endpoint.starts_with("http") {
        spec.endpoint.to_string()
    } else {
        format!("{}{}", base_url.trim_end_matches('/'), spec.endpoint)
    };
    let mut body: serde_json::Value = match spec.body {
        Some(raw) => serde_json::from_str(raw)
            .map_err(|e| DriverError::BuildRequest(format!("catalog body is not JSON: {e}")))?,
        None => serde_json::json!({}),
    };
    let mut query: Vec<String> = Vec::new();
    match spec.pagination {
        CatalogPagination::None => {}
        CatalogPagination::Cursor { cursor_field, .. } => {
            if let Some(c) = cursor {
                if spec.method == CatalogMethod::Post {
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert(
                            cursor_field.to_string(),
                            serde_json::Value::String(c.into()),
                        );
                    }
                } else {
                    query.push(format!("{cursor_field}={c}"));
                }
            }
        }
        CatalogPagination::Page {
            page_param,
            size_param,
            page_size,
            ..
        } => {
            let page_no = page + 1;
            if spec.method == CatalogMethod::Post {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert(page_param.to_string(), serde_json::json!(page_no));
                    obj.insert(size_param.to_string(), serde_json::json!(page_size));
                }
            } else {
                query.push(format!("{page_param}={page_no}"));
                query.push(format!("{size_param}={page_size}"));
            }
        }
    }
    let url = if query.is_empty() {
        base
    } else {
        format!(
            "{base}{}{}",
            if base.contains('?') { "&" } else { "?" },
            query.join("&")
        )
    };
    let body_bytes = match spec.method {
        CatalogMethod::Get => Vec::new(),
        CatalogMethod::Post => serde_json::to_vec(&body)
            .map_err(|e| DriverError::BuildRequest(format!("catalog body encode failed: {e}")))?,
    };
    Ok((url, body_bytes))
}

fn catalog_effective_free(spec: &CatalogSpec) -> Option<FreeCriteria> {
    match (spec.paid_visible, spec.free_filter) {
        (false, Some(f)) => Some(f),
        (false, None) => Some(FreeCriteria::ZeroInputAndOutput),
        (true, f) => f,
    }
}

fn catalog_models_from_shape(
    shape: CatalogShape,
    parser: CatalogParser,
    body: &serde_json::Value,
    free: Option<FreeCriteria>,
) -> Vec<UpstreamModel> {
    match shape {
        CatalogShape::Direct => catalog_models_from_json(parser, body, free),
        CatalogShape::Wrapped { key } => match json_path(body, key) {
            Some(inner) => catalog_models_from_json(parser, inner, free),
            None => Vec::new(),
        },
    }
}

/// 点分路径取值(`data.next` / `next`;缺失 = None)。
fn json_path<'a>(v: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    let mut cur = v;
    for seg in path.split('.') {
        cur = cur.get(seg)?;
    }
    Some(cur)
}

/// 游标页是否允许继续:声明 `more_field` 时必须为 true;未声明 = 旧行为(继续)。
fn catalog_more_available(body: &serde_json::Value, more_field: Option<&str>) -> bool {
    more_field
        .is_none_or(|more| json_path(body, more).and_then(serde_json::Value::as_bool) == Some(true))
}

/// 驱动能力声明(管理端只读协议目录展示;CHANNEL_V1 §3.4)。
///
/// APOGEE_V1 D6.3-G6:`stream` 字段物理退役(幽灵功能位)。
/// VERTEX_V1 D1(不变量 V9):`images` 位随之退役 —— 网关不感知模型能力,
/// 生图请求直达上游,不支持即其错误透传;残留的唯一能力位是
/// **上游是否提供目录 API**(协议事实,非模型能力),驱动 409
/// `catalog_unsupported` 的诚实性声明。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverCapabilities {
    pub list_models: bool,
    /// SAMARIUM_V1 D7:余额查询能力声明(与 `query_balance` 实现一致性由
    /// 驱动自守;底座按此位分叉呈现「查询余额」按钮 —— 诚实纪律 V192)。
    pub query_balance: bool,
}

/// SAMARIUM_V1 D7:标准化余额事实(`query_balance` 归一出口)。金额以
/// **字符串十进制**承载(上游多以字符串报价,底座零浮点参与;呈现层直接展示)。
#[derive(Debug, Clone, serde::Serialize)]
pub struct DriverBalance {
    /// ISO 4217 小写(如 "usd");上游未声明 = "usd"(OpenAI 系聚合缺省轴)
    pub currency: String,
    /// 可用余额(十进制串,如 "95.50")
    pub balance: String,
    /// 累计已用(十进制串;上游未给 = None)
    pub total_used: Option<String>,
    /// UNTRIOCTIUM_V1 T3(WO-136 令①⑧):**总额度**(十进制串) —— 前端进度条
    /// 分母(used/total);上游未声明 = None(诚实纪律:宁缺毋造,禁前端猜)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<String>,
}

/// UNQUADNILIUM_V1 令②(第一百三十八次业主令):领取额度归一出口(参考实现实证
/// 形态 = zcode `billing/preview` + `billing/claim` 套餐制体验包)。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ClaimQuotaOutcome {
    /// 本次实际领取到的 plan_id(空 = 无新增领取)
    pub claimed_plan_ids: Vec<String>,
    /// 上游判「已领过」(1003 形态;含体验窗已结束的变体)
    pub already_claimed: bool,
    /// 归一后的可读说明(呈现面直出;上游原文优先,禁本地改写语义)
    pub message: String,
}

/// UNQUADNILIUM_V1 令④追补:领取人机验证参数(业主令「由前端领取时加载
/// 人机验证窗口」—— 前端过阿里云滑块后把不透明验证串随领取上送,驱动原样
/// 上转发给上游;参考实现协议 = 头 `X-Aliyun-Captcha-Verify-Param` /
/// `X-Aliyun-Captcha-Verify-Region`,只在有值时携带)。
#[derive(Clone, Debug)]
pub struct ClaimCaptcha<'a> {
    /// 前端求解得到的不透明验证串(阿里云无痕验证 verifyParam)
    pub verify_param: &'a str,
    /// SDK 地区标识(可选;上游头 `X-Aliyun-Captcha-Verify-Region`)
    pub region: Option<&'a str>,
}

/// 领取人机验证的风控配置(前端初始化阿里云滑块 SDK 的要素;参考实现协议 =
/// 上游 `client/configs` 的 `data.configs.captcha` 段)。
#[derive(Clone, Debug)]
pub struct ClaimCaptchaConfig {
    /// 上游此刻是否要验证码(false = 前端不弹窗直接领取)
    pub enabled: bool,
    /// SDK 站点前缀(`window.AliyunCaptchaConfig.prefix`)
    pub prefix: String,
    /// 场景 id(`initAliyunCaptcha` 的 `SceneId`)
    pub scene_id: String,
    /// SDK 站点地区(`window.AliyunCaptchaConfig.region`;缺省 `ga`)
    pub region: String,
}

/// 上游模型目录条目(渠道发现导入数据源,CHANNEL_V1 §3.5)。
///
/// VERTEX_V1 D1:模态 / 上下文长度 / 最大输出 tokens 随网关能力感知退役,
/// 条目只剩 **wire 锚 + 上游成本参考价**(供管理员录入时参考,零计费消费;
/// 诚实性纪律不变:任一字段 None = 上游未声明,宁缺毋造)。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct UpstreamModel {
    /// 上游真实模型名(如 `gpt-4o`;wire 锚)
    pub name: String,
    /// FRANCIUM_V1 D10(令⑩):可读展示名(上游给出才填;None = 前端回落 wire id)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// FRANCIUM_V1 D10:上下文窗口 / 最大输出(tokens;None = 上游未声明)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    /// FRANCIUM_V1 D10:能力声明(None = 未声明,禁猜)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_image: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    /// 上游成本参考(USD/1M tokens,平台统一口径;None = 上游未声明)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_input_per_1m_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_output_per_1m_usd: Option<f64>,
}

impl UpstreamModel {
    /// 裸名条目(无元数据上游 / 厂商构造点统一入口;SUMMIT D8)。
    pub fn bare(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            display_name: None,
            context_window: None,
            max_output_tokens: None,
            supports_image: None,
            reasoning: None,
            price_input_per_1m_usd: None,
            price_output_per_1m_usd: None,
        }
    }
}

// ─── 目录条目 best-effort 解析(骨架共用单源;VERTEX D1 收缩为价格参考)────

/// USD/token(OpenRouter `pricing` 口径)→ USD/1M(平台统一口径,R9 分母)换算。
pub const USD_PER_TOKEN_TO_PER_1M: f64 = 1_000_000.0;

fn catalog_positive_f64(v: &serde_json::Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        .filter(|f| f.is_finite() && *f > 0.0)
}

/// OpenAI 族 `/models` 单条目 best-effort 解析(completions/anthropic 两骨架共用;
/// 缺 `id` → None = 弃条):仅采信 `pricing.prompt` / `pricing.completion`
/// (字符串或数值小数,USD/token → ×1e6 归一 USD/1M;缓存价无上游共识,不建模)。
pub fn catalog_entry_from_openai_json(entry: &serde_json::Value) -> Option<UpstreamModel> {
    let name = entry.get("id").and_then(|v| v.as_str())?;
    let mut m = UpstreamModel::bare(name);
    if let Some(p) = entry.get("pricing").filter(|p| p.is_object()) {
        let conv = |k: &str| {
            p.get(k)
                .and_then(catalog_positive_f64)
                .map(|f| f * USD_PER_TOKEN_TO_PER_1M)
        };
        m.price_input_per_1m_usd = conv("prompt");
        m.price_output_per_1m_usd = conv("completion");
    }
    Some(m)
}

/// RHENIUM_V1 T2.1:客户端协议头出站应用(宿主已白名单化,这里是最后一道闸)。
///
/// 只放行协议语义头;鉴权、逐跳、转发链、内容协商一律拒绝覆盖 —— 与
/// `vendor_config.headers` 的禁例同集(`x-forwarded-for`/`x-real-ip`/`forwarded`)。
pub fn apply_forwarded_headers(
    mut builder: reqwest::RequestBuilder,
    policy: &OutboundPolicy,
) -> reqwest::RequestBuilder {
    const FORBIDDEN: [&str; 14] = [
        "authorization",
        "x-api-key",
        "x-goog-api-key",
        "content-type",
        "content-length",
        "host",
        "connection",
        "transfer-encoding",
        "accept-encoding",
        "cookie",
        "set-cookie",
        "x-forwarded-for",
        "x-real-ip",
        "forwarded",
    ];
    for (name, value) in &policy.client_headers {
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN.contains(&lower.as_str()) {
            continue;
        }
        let Ok(n) = reqwest::header::HeaderName::from_bytes(lower.as_bytes()) else {
            continue;
        };
        let Ok(v) = reqwest::header::HeaderValue::from_str(value) else {
            continue;
        };
        builder = builder.header(n, v);
    }
    builder
}

/// RHENIUM_V1 T2.2:同方言出站 URL 附加客户端 query(签名前调用,签名覆盖最终串)。
pub fn with_forwarded_query(url: &str, policy: &OutboundPolicy, same_dialect: bool) -> String {
    match policy
        .client_query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty() && *q != "?")
    {
        Some(q) if same_dialect => {
            let q = q.trim_start_matches('?');
            if url.contains('?') {
                format!("{url}&{q}")
            } else {
                format!("{url}?{q}")
            }
        }
        _ => url.to_string(),
    }
}

/// 出站超时与中继策略(APOGEE_V1 D6.2;Driver trait v5;RHENIUM_V1 扩展)。
///
/// 底座按 settings 键逐请求构造并经形参注入(每请求读库、改完即生效);
/// 驱动零硬编码超时(原协议脚手架 600s/30s 常量与 opencode 20s 特例收编)。
/// `connect` 属 reqwest Client 构造(装配层),不在本策略面(启动生效档)。
///
/// 中继字段全是**宿主决定、驱动执行**:Core 不预设「要不要 usage」「要不要会话亲和」,
/// 也不认识计费(RHENIUM_V1 T5.1)。
#[derive(Debug, Clone)]
pub struct OutboundPolicy {
    /// 非流式请求 / 流建立后整段响应的挂钟上限
    pub request: std::time::Duration,
    /// 目录/列表类短请求上限
    pub list: std::time::Duration,
    /// 客户端入口方言。`Some(egress)` ⇒ 流式直通(字节原样);
    /// `None` 或不同方言 ⇒ canonical chunk 输出。
    pub ingress: Option<Protocol>,
    /// 宿主要求流式上游回 usage 帧(宿主为计量而开;Core 零默认注入)。
    pub include_usage: bool,
    /// 宿主允许由客户端会话提示派生 `prompt_cache_key`。
    pub session_affinity: bool,
    /// 宿主已白名单化的客户端头,原样附到出站请求(鉴权/UA/content-type 不可覆盖)。
    pub client_headers: Vec<(String, String)>,
    /// 宿主已白名单化的客户端 query(以 `?` 起头或为空),仅同方言出站附加。
    pub client_query: Option<String>,
}

impl Default for OutboundPolicy {
    fn default() -> Self {
        Self {
            request: std::time::Duration::from_secs(600),
            list: std::time::Duration::from_secs(30),
            ingress: None,
            include_usage: false,
            session_affinity: false,
            client_headers: Vec::new(),
            client_query: None,
        }
    }
}

/// HAFNIUM_V1 D4:驱动声明的**出站传输档**(装配层据此决定注入哪把 client;
/// 驱动仍零自建连接 —— C10 语义不变,只是同一装配面多备一把标准形)。
/// 缺省 `None` = 共享缺省 client(h1/h2 自协商,ALPN 随上游)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct TransportProfile {
    /// 强制 HTTP/1.1(禁 h2)。设计先例:置空 `TLSNextProto` 可真禁 h2—— 半死 h2 流复用是生产实测故障形态,
    /// 且 HTTP 版本本身是可被上游观测的指纹要素。
    pub http1_only: bool,
    /// WO-156 D8:该驱动的出站 TLS 是否可关闭证书校验(默认 true)。
    /// 自管 TLS 的旁路(如本地 TLS 代理)声明 false ⇒ 实例开关置灰并拒写。
    pub tls_verify_supported: bool,
    /// T3(2026-12-18):驱动自建出站传输(自管 TLS/socket 服务端)的**声明位**。
    /// 宿主仍只注入标准 client;该位不驱动宿主行为,供驱动仓边界门禁区分
    /// 「声明过的传输实现」与「绕过装配层偷偷自建」。缺省 false ⇒ 驱动源码
    /// 禁 `SslConnector`/`TcpListener` 等自建传输符号。
    #[serde(skip)]
    pub custom_egress: bool,
}

impl Default for TransportProfile {
    fn default() -> Self {
        Self {
            http1_only: false,
            tls_verify_supported: true,
            custom_egress: false,
        }
    }
}

/// HYDRARGYUM_V1 D4(第七十次业主令① / 审计 L-14):驱动对 `max_tokens` 的
/// **协议收敛声明**。
///
/// 为什么需要声明:某些上游协议对 `max_tokens` 有硬约束(trae 上限 64000)或要求
/// 合法缺省(minimax / zcode / codearts / anthropic-messages 代填)。这类改写
/// **必须发生在驱动侧**(协议知识属驱动),但此前是**无声**的 —— 客户端参数被改
/// 而无人知晓 = 隐性行为(业主令① 的同族)。
///
/// **单源纪律**:驱动必须用**同一份声明**去改写请求(声明与行为同源),禁两处常量。
/// 底座据此在台账记下「参数已被上游协议收敛:a→b」,管理端可见。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MaxTokensConvergence {
    /// 上限:请求值 > 此值 ⇒ 收敛为该值
    pub ceiling: Option<u32>,
    /// 缺省:请求值缺失或非法(0)⇒ 补此值
    pub default_tokens: Option<u32>,
}

impl MaxTokensConvergence {
    /// 收敛计算单点(声明与行为同源):返回 `(生效值, 是否发生收敛)`。
    pub fn converge(self, requested: Option<u32>) -> (Option<u32>, bool) {
        match requested {
            Some(v) if v > 0 => match self.ceiling {
                Some(c) if v > c => (Some(c), true),
                _ => (Some(v), false),
            },
            _ => match self.default_tokens {
                Some(d) => (Some(d), true),
                None => (requested, false),
            },
        }
    }

    /// 收敛事实的**可读形态**(台账/调试台显示「a→b」;`None` = 未收敛)。
    pub fn describe(self, requested: Option<u32>) -> Option<String> {
        let (effective, changed) = self.converge(requested);
        if !changed {
            return None;
        }
        let from = requested
            .filter(|v| *v > 0)
            .map_or_else(|| "unset".to_string(), |v| v.to_string());
        Some(format!("{from}->{}", effective.unwrap_or(0)))
    }
}

/// 所有驱动必须实现的统一接口(BP §5.2)。
#[async_trait]
pub trait Driver: Send + Sync + std::fmt::Debug {
    /// 厂商唯一标识(= `vendors.name`,如 custom / opencode;VENDOR_V1 D2 正名)
    fn name(&self) -> &str;

    /// 厂商清单自声明(RECTIFY_V3 D15;静态,无实例化开销)
    fn manifest(&self) -> &'static DriverManifest;

    /// 能力声明(协议目录;实现必须与自身行为一致)
    fn capabilities(&self) -> DriverCapabilities;

    /// HYDRARGYUM_V1 D4(第七十次业主令① / 审计 L-14):`max_tokens` 协议收敛声明。
    ///
    /// 缺省 = 零收敛(透明代理);有收敛的驱动**必须**覆写,且改写逻辑吃
    /// [`MaxTokensConvergence::converge`](声明与行为同源)。
    fn max_tokens_convergence(&self) -> Option<MaxTokensConvergence> {
        None
    }

    /// HYDRARGYUM_V1 D4(第七十次业主令① / 审计 L-15):驱动侧**请求体硬上限**
    /// (字节;`None` = 无驱动级闸)。
    ///
    /// 与 L-14 同族:约束真实存在(raccoon 10 MB,超限 413 fail-closed)但此前
    /// 界面不可见 ⇒ 客户端拿到 413 却不知道为什么。声明后管理端可见。
    fn max_request_body_bytes(&self) -> Option<u64> {
        None
    }

    /// 调用物理模型(纯技术调用,无任何业务逻辑;BP §5.2)。
    /// NOVA_V1 D4:`egress` = 本次调用的出站 wire 协议(底座按「入口方言 ∈
    /// 提供商有效集」门禁解析,多协议厂商据此分派协议腿)。
    /// APOGEE_V1 D6.2(trait v5):`policy` = 底座按 settings 键逐请求构造的
    /// 出站超时策略(驱动零硬编码超时)。
    async fn invoke(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<UnifiedResponse, DriverError>;

    /// 流式调用(BP 沉默的兼容性扩展):返回 OpenAI 形态 SSE 字节流 + 用量槽。
    /// 不支持流式的驱动返回 [`DriverError::Unsupported`]。
    async fn invoke_stream(
        &self,
        credential: &ChannelCredential,
        physical_model: &PhysicalModel,
        request: &UnifiedRequest,
        egress: Protocol,
        policy: &OutboundPolicy,
    ) -> Result<StreamHandle, DriverError>;

    /// Exact upstream input token count; unsupported drivers must not estimate.
    /// `request.model` is the physical upstream name; credential holds the resolved
    /// base URL (including protocol suffix/model override). Clear raw_body for a
    /// cross-dialect call, just as for invoke. Does not generate model output.
    async fn count_tokens(
        &self,
        _credential: &ChannelCredential,
        _request: &UnifiedRequest,
        _egress: Protocol,
        _policy: &OutboundPolicy,
    ) -> Result<u32, DriverError> {
        Err(DriverError::Unsupported(
            "native token counting is not implemented by this driver".into(),
        ))
    }

    /// 枚举上游可用模型(渠道自动同步;CHANNEL_V1 §3.5)。
    /// 不支持模型目录的驱动返回 [`DriverError::Unsupported`]。
    async fn list_models(
        &self,
        credential: &ChannelCredential,
        policy: &OutboundPolicy,
    ) -> Result<Vec<UpstreamModel>, DriverError>;

    /// RADON_V1 D1(令①;RD-45):凭证入库前校验契约。
    ///
    /// 缺省 = 有能力目录则拉一次目录(等价于「Key 能否列模型」),无目录能力
    /// 则回落 [`DriverError::Unsupported`](诚实纪律:不伪装已校验)。
    /// 驱动可覆写为更轻的端点探测;失败 ⇒ 提交 422 且**不落行**。
    async fn validate(
        &self,
        credential: &ChannelCredential,
        policy: &OutboundPolicy,
    ) -> Result<(), DriverError> {
        if self.capabilities().list_models {
            self.list_models(credential, policy).await.map(|_| ())
        } else {
            Err(DriverError::Unsupported(
                "this vendor does not provide a credential validation endpoint".into(),
            ))
        }
    }

    /// RADON_V1 D1:目录腿**声明**(端点 + 解析器 + 免费判据)。
    ///
    /// 缺省 `None` = 该厂商无目录端点 ⇒ `capabilities().list_models` 必须为
    /// `false`(诚实纪律:禁内置静态清单伪装支持)。声明了 `Some` 的驱动在
    /// `list_models` 内以 [`fetch_catalog`] 机械拉取 —— 端点/解析/免费判据
    /// 全在声明里,驱动零散落逻辑。
    fn catalog(&self) -> Option<&'static CatalogSpec> {
        None
    }

    /// RADON_V1 D1:厂商私有目录形状(声明位;`list_models` 覆写实现)。
    fn catalog_bespoke(&self) -> bool {
        false
    }

    /// RADON_V1 D1:驱动内嵌静态清单(离线兜底;与 `catalog_source()` 一致)。
    fn catalog_snapshot(&self) -> Option<&'static [&'static str]> {
        None
    }

    /// RADON_V1 D1:目录来源判别位(管理端出参/负控用;默认按声明推导)。
    fn catalog_source(&self) -> CatalogSource {
        if self.catalog_snapshot().is_some() {
            CatalogSource::BuiltinSnapshot
        } else if self.catalog_bespoke() {
            CatalogSource::Bespoke
        } else if self.catalog().is_some() {
            CatalogSource::Endpoint
        } else if self.capabilities().list_models {
            // RADON_V1 D1:旧世代驱动以 `list_models` 覆写表达厂商私有目录
            // (无 `CatalogSpec`);诚实归入 bespoke,不伪装远端端点。
            CatalogSource::Bespoke
        } else {
            CatalogSource::Unsupported
        }
    }

    /// RADON_V1 D1:实例未显式配置 Base URL 时的驱动缺省接入点。
    /// 声明序 = 显式 `default_base_url` > 内置接入点首行;`None` = 必须由
    /// 平台实例显式配置(新模型下实例创建要求 base_url)。
    fn default_base_url(&self) -> Option<&'static str> {
        self.manifest()
            .built_in
            .and_then(|b| b.endpoints.first())
            .map(|e| e.url)
    }

    /// 默认接入点兜底(VENDOR_V1 D9):渠道接入点与凭据双空时,驱动可声明
    /// 自描述默认 base_url(如 OpenCode zen/go 直达,配合匿名凭据)。返回
    /// None = 无默认接入点,invoker 维持 409 `credential_not_set`。
    fn fallback_base_url(&self, _credential: &ChannelCredential) -> Option<String> {
        None
    }

    /// SAMARIUM_V1 D7(第六十次业主要求⑤「支持主流的余额查询」):可选余额
    /// 查询端口 —— 返回标准化余额事实(币种 + 字符串金额,由驱动负责从
    /// 上游私有响应形状归一)。缺省 [`DriverError::Unsupported`] = 该厂商
    /// 无余额面(诚实纪律 V192:底座与前端按 `capabilities` 分叉呈现,
    /// **禁伪装支持**)。凭据行「查询余额」按钮仅对实现者渲染。
    async fn query_balance(
        &self,
        _credential: &ChannelCredential,
        _policy: &OutboundPolicy,
    ) -> Result<DriverBalance, DriverError> {
        Err(DriverError::Unsupported(
            "balance query is not implemented by this vendor".into(),
        ))
    }

    /// UNQUADNILIUM_V1 令②:领取能力声明(与 `claim_quota` 实现一致性由驱动
    /// 自守;底座与前端按此位分叉呈现「领取额度」按钮 —— 诚实纪律 V192,
    /// 禁伪装支持)。缺省 `false` = 该厂商无领取面。
    fn supports_claim(&self) -> bool {
        false
    }

    /// UNQUADNILIUM_V1 令②(业主令②「不仅支持查看额度进度条,还要支持领取额度」):
    /// 可选领取额度端口。缺省 [`DriverError::Unsupported`] = 该厂商无领取面。
    ///
    /// 机器特征契约:「同一台机器只能领取一次」的判定参数 = 上游风控按
    /// **`X-Device-Mid`** 关联设备(参考实现实证:缺失/非 UUID 形态即 3001)。因此
    /// `credential_uid`(网关侧凭证专业 id `crd_*`)由调用方传入,驱动按它
    /// **确定性派生**每凭证恒定指纹(参考实现公式 `md5("machine:<uid>")` 整形
    /// UUIDv4)—— 跨请求恒定、零持久化、零共享态(C9)。
    ///
    /// UNQUADNILIUM_V1 令④追补(业主令「由前端领取时加载人机验证窗口」):
    /// `plan_id` 缺省 = 驱动自行探测取最优;`captcha` = 前端过阿里云滑块得到
    /// 的验证参数(上游 3007 = 领取动作逐次强制人机验证,真机实证),驱动把它
    /// 原样放上转发头。上游风控不要码时前端不弹窗、此处为 None。
    async fn claim_quota(
        &self,
        _credential: &ChannelCredential,
        _credential_uid: &str,
        _plan_id: Option<&str>,
        _captcha: Option<&ClaimCaptcha<'_>>,
        _policy: &OutboundPolicy,
    ) -> Result<ClaimQuotaOutcome, DriverError> {
        Err(DriverError::Unsupported(
            "quota claim is not implemented by this vendor".into(),
        ))
    }

    /// UNQUADNILIUM_V1 令④追补:领取人机验证的风控配置(前端据此决定是否
    /// 弹验证码窗口并初始化阿里云滑块 SDK)。缺省 [`Ok(None)`] = 该厂商无
    /// 此面(前端不弹窗,直接领取,由上游判)。配置属渠道公共信息,随凭证
    /// 解析只为定位渠道/驱动。
    async fn claim_captcha_config(
        &self,
        _credential: &ChannelCredential,
    ) -> Result<Option<ClaimCaptchaConfig>, DriverError> {
        Ok(None)
    }

    /// ORION_V1 D2:协议腿 URL 前缀(声明式,底座机械拼接)。
    ///
    /// 背景:同一上游主机可能按协议分址(如 DeepSeek 的 anthropic 兼容腿
    /// `https://api.deepseek.com/anthropic`)。本方法让厂商**声明**腿前缀,
    /// 底座调用期把前缀拼接于所选接入点 base_url 之后 —— 接入点池保持
    /// 「一主机一行」,Base URL 与接口协议彻底解耦(CRAFT_V1 D5 时代把腿
    /// 路径烘焙成第二条内置接入点的形态退役)。
    ///
    /// 契约:声明数据,底座零厂商名感知;缺省 None = 单一 base 承载全部
    /// 协议(六厂商中仅按协议分址的厂商覆写)。前缀以 `/` 开头、无尾 `/`
    /// (协议脚手架随后拼自身固定路径,如 `/v1/messages`)。
    fn protocol_base_suffix(&self, _protocol: Protocol) -> Option<&'static str> {
        None
    }

    /// 图片生成(OpenAI Images API 透传;PORTAL_V1 §7.2)。
    /// NOVA_V1 D4:`egress` 语义同 [`Driver::invoke`](images 入口方言恒为
    /// openai-completions;转换启用态可为有效集任一 OpenAI 系协议)。
    /// 不支持图片的驱动(如 anthropic)返回 [`DriverError::Unsupported`]。
    async fn generate_images(
        &self,
        _credential: &ChannelCredential,
        _physical_model: &PhysicalModel,
        _request: &ImagesGenerationRequest,
        _egress: Protocol,
        _policy: &OutboundPolicy,
    ) -> Result<UnifiedImagesResponse, DriverError> {
        Err(DriverError::Unsupported(
            "images not supported by this driver".into(),
        ))
    }

    /// 标准 OpenAI Audio Speech 生成(`POST {base}/audio/speech`,二进制音频)。
    /// 默认 `Unsupported`;实现 = openai-completions 脚手架与其委托者。
    async fn generate_speech(
        &self,
        _credential: &ChannelCredential,
        _physical_model: &PhysicalModel,
        _request: &SpeechRequest,
        _egress: Protocol,
        _policy: &OutboundPolicy,
    ) -> Result<SpeechResponse, DriverError> {
        Err(DriverError::Unsupported(
            "speech not supported by this driver".into(),
        ))
    }

    /// RHENIUM_V1 T4.1:原生体中继(转写/翻译/重排/图像编辑)。
    ///
    /// 宿主已完成 model 映射与 multipart 字段改写;驱动只做「固定路径 + 原样
    /// 字节 + 原样 content-type」的出站与回程,不解析、不重编码。
    async fn invoke_raw(
        &self,
        _credential: &ChannelCredential,
        _physical_model: &PhysicalModel,
        _request: &crate::wire::RawMediaRequest,
        _op: EgressOp,
        _policy: &OutboundPolicy,
    ) -> Result<crate::wire::RawMediaResponse, DriverError> {
        Err(DriverError::Unsupported(
            "raw media relay not supported by this driver".into(),
        ))
    }

    /// MENDELEVIUM_V1 D8(MD-G4 / 令⑪「主流 REST API」):Embeddings 腿
    /// (OpenAI 兼容 `POST {base}/embeddings`,请求体原样保真,model 由本方法
    /// 改写为物理模型名)。默认 `Unsupported`;实现 = openai-completions 脚手架
    /// 与其委托者(support `VendorDriver`)。响应信封原样透传,token 计费口径与
    /// 图片腿同一整数轨道(无 usage = 0 成本语义)。
    async fn embed(
        &self,
        _credential: &ChannelCredential,
        _physical_model: &PhysicalModel,
        _body: &serde_json::Value,
        _egress: Protocol,
        _policy: &OutboundPolicy,
    ) -> Result<UnifiedEmbeddingsResponse, DriverError> {
        Err(DriverError::Unsupported(
            "embeddings not supported by this driver".into(),
        ))
    }

    /// WO-155 D5/T4:视频建单(异步任务;上游返回任务 id + 初始状态)。
    /// 默认 `Unsupported` —— 未取得真实上游证据的驱动禁成功占位(诚实门控)。
    async fn create_video(
        &self,
        _credential: &ChannelCredential,
        _physical_model: &PhysicalModel,
        _request: &VideoCreateRequest,
        _egress: Protocol,
        _policy: &OutboundPolicy,
    ) -> Result<VideoTask, DriverError> {
        Err(DriverError::Unsupported(
            "video not supported by this driver".into(),
        ))
    }

    /// WO-155 D5/T4:视频任务查询(轮询;`task_id` = 上游任务 id)。
    async fn query_video(
        &self,
        _credential: &ChannelCredential,
        _physical_model: &PhysicalModel,
        _task_id: &str,
        _egress: Protocol,
        _policy: &OutboundPolicy,
    ) -> Result<VideoTask, DriverError> {
        Err(DriverError::Unsupported(
            "video not supported by this driver".into(),
        ))
    }

    /// WO-155 D5/T4:视频内容下载(完成态取二进制;上游 MIME 可信则保留)。
    async fn fetch_video_content(
        &self,
        _credential: &ChannelCredential,
        _physical_model: &PhysicalModel,
        _task_id: &str,
        _egress: Protocol,
        _policy: &OutboundPolicy,
    ) -> Result<VideoContent, DriverError> {
        Err(DriverError::Unsupported(
            "video not supported by this driver".into(),
        ))
    }
}

/// 驱动层错误。`Upstream` 携带上游错误信封要素,由网关映射为 OpenAI 错误。
#[derive(thiserror::Error, Debug)]
pub enum DriverError {
    /// 上游返回非 2xx:status + OpenAI 形态错误体(message/type/param/code)。
    /// `raw_error`(TRANSPARENT_V1 A6):上游 `error` 对象的完整 JSON(含官方四字段
    /// 之外的提供商私有字段),网关据此字节级透传响应体,零字段损耗;None 时回退
    /// 四字段重建(非 JSON 错误体 / 内部构造)。
    #[error("upstream error {status}: {message}")]
    Upstream {
        status: u16,
        message: String,
        error_type: String,
        /// `Box<str>`(YTTRIUM_V1:DriverError 尺寸纪律 —— result_large_err 128B 阈,
        /// 八字段合计必须压线之下;消费点 map 回 String)
        param: Option<Box<str>>,
        code: Option<String>,
        raw_error: Option<Box<serde_json::Value>>,
        /// 上游在被拒时同样会回追踪头(GERMANIUM_V1 D1/V156:失败行才是需要
        /// 拿单号去找上游对账的那一行);无应答 = None。Box 化沿 `raw_error`
        /// 同纪律(clippy::result_large_err:七字段合尺寸越 128B 阈)。
        request_id: Option<Box<String>>,
        /// 上游 `Retry-After` 头(YTTRIUM_V1 D1.4/V234,秒制;**u32** = 尺寸纪律
        /// 与 result_large_err 同律,秒值 ≤86400 绰绰有余):冷却时长取
        /// `max(settings 地板, 本值)`,封顶 3600s;头缺失/非秒制 = None(不猜)。
        /// 协议层单点解析(通用 HTTP 语义,零厂商名);参考实现均 Retry-After 感知,L-02 收编。
        retry_after: Option<u32>,
    },
    /// 传输层失败(连接/超时/DNS)
    #[error("transport error: {0}")]
    Transport(String),
    /// 上游响应无法解析
    #[error("response parse failed: {0}")]
    ParseResponse(String),
    /// 请求构建失败
    #[error("request build failed: {0}")]
    BuildRequest(String),
    /// 能力不支持(如流式/模型目录)
    #[error("unsupported by driver: {0}")]
    Unsupported(String),
}

impl DriverError {
    pub fn transport(msg: impl Into<String>) -> Self {
        DriverError::Transport(msg.into())
    }

    /// 便捷构造:仅 status + message(无提供商私有字段,raw_error = None)。
    pub fn upstream_simple(status: u16, message: impl Into<String>) -> Self {
        DriverError::Upstream {
            status,
            message: message.into(),
            error_type: "api_error".to_string(),
            param: None,
            code: None,
            raw_error: None,
            request_id: None,
            retry_after: None,
        }
    }

    /// 上游在被拒时给出的追踪单号(仅 `Upstream` 变体可能有;GERMANIUM_V1 D1)。
    pub fn upstream_request_id(&self) -> Option<&str> {
        match self {
            DriverError::Upstream {
                request_id: Some(rid),
                ..
            } => Some(rid.as_str()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod hmac_signing_tests {
    use super::*;

    /// CERASUS_V1 D2 参考规格(头名与路径为通用契约;
    /// 本测试零依赖厂商 crate,向量由 node:crypto 独立生成 —— 见任务书 D9)。
    fn spec() -> HmacRequestSigning {
        HmacRequestSigning {
            client_id: "test-client".into(),
            signed_path: "/chat/completions",
            client_id_header: "X-Client-ID",
            timestamp_header: "X-Timestamp",
            signature_header: "X-Signature",
        }
    }

    const BODY: &[u8] =
        br#"{"model":"glm-4.5-flash","messages":[{"role":"user","content":"hi"}],"max_tokens":5}"#;

    #[test]
    fn signature_matches_reference_vector() {
        // 向量(2026-09-10,哑密钥 test-secret):node crypto.createHmac('sha256',
        // 'test-secret').update(六段 "\n" 连接).digest('hex')
        let headers =
            hmac_request_signature(&spec(), "test-secret", "POST", "", BODY, 1_700_000_000);
        assert_eq!(headers.len(), 3);
        assert_eq!(
            headers[0],
            ("X-Client-ID".to_string(), "test-client".to_string())
        );
        assert_eq!(
            headers[1],
            ("X-Timestamp".to_string(), "1700000000".to_string())
        );
        assert_eq!(
            headers[2],
            (
                "X-Signature".to_string(),
                "bd3bb19ee1818f9e40cd408864c60ae366bfaef8116726ed1d2f1c757b5085e9".to_string()
            )
        );
    }

    #[test]
    fn signature_is_sensitive_to_body_and_timestamp() {
        let baseline = hmac_request_signature(&spec(), "k", "POST", "", BODY, 1);
        let other_body = hmac_request_signature(&spec(), "k", "POST", "", br#"{"a":1}"#, 1);
        let other_ts = hmac_request_signature(&spec(), "k", "POST", "", BODY, 2);
        let other_secret = hmac_request_signature(&spec(), "k2", "POST", "", BODY, 1);
        let sig = |h: &[(String, String)]| h[2].1.clone();
        assert_ne!(sig(&baseline), sig(&other_body));
        assert_ne!(sig(&baseline), sig(&other_ts));
        assert_ne!(sig(&baseline), sig(&other_secret));
    }

    #[test]
    fn method_is_normalized_to_uppercase() {
        let a = hmac_request_signature(&spec(), "k", "post", "", BODY, 1);
        let b = hmac_request_signature(&spec(), "k", "POST", "", BODY, 1);
        assert_eq!(a, b);
    }

    #[test]
    fn request_auth_none_keeps_bearer_semantics() {
        // signing 缺省 = 既有 Bearer 语义(历史行为逐字节等价)
        let cred = ChannelCredential {
            proxy_url: None,
            api_key: "sk-test".into(),
            ..Default::default()
        };
        let signed = cred
            .sign_outbound("POST", "https://x/y", "", BODY.to_vec())
            .unwrap();
        assert_eq!(signed.auth, RequestAuth::Bearer("sk-test".into()));
        assert_eq!(signed.body, BODY.to_vec());
    }

    #[test]
    fn request_auth_signed_emits_three_headers() {
        let cred = ChannelCredential {
            proxy_url: None,
            api_key: "k".into(),
            signing: Some(SigningSpec::Hmac(EmbeddedSigningSpec {
                client_id: "test-client",
                signed_path: "/chat/completions",
                client_id_header: "X-Client-ID",
                timestamp_header: "X-Timestamp",
                signature_header: "X-Signature",
            })),
            ..Default::default()
        };
        let signed = cred
            .sign_outbound("POST", "https://x/y", "", BODY.to_vec())
            .unwrap();
        let RequestAuth::Headers(headers) = signed.auth else {
            panic!("signed credential must resolve to Headers auth");
        };
        assert_eq!(headers[0].0, "X-Client-ID");
        assert_eq!(headers[1].0, "X-Timestamp");
        assert_eq!(headers[2].0, "X-Signature");
        // timestamp 为当前秒级 unix 时间;签名与其一致(自洽性)
        let ts: i64 = headers[1].1.parse().unwrap();
        let expected = hmac_request_signature(&spec(), "k", "POST", "", BODY, ts);
        assert_eq!(headers, expected);
    }

    #[test]
    fn request_auth_rejects_invalid_header_value() {
        // vendor_config 注入非法头值 → BuildRequest 收敛,不 panic
        let embedded = EmbeddedSigningSpec {
            client_id: "bad\nid",
            signed_path: "/chat/completions",
            client_id_header: "X-Client-ID",
            timestamp_header: "X-Timestamp",
            signature_header: "X-Signature",
        };
        let cred = ChannelCredential {
            proxy_url: None,
            api_key: "k".into(),
            signing: Some(SigningSpec::Hmac(embedded)),
            ..Default::default()
        };
        assert!(matches!(
            cred.sign_outbound("POST", "https://x/y", "", BODY.to_vec()),
            Err(DriverError::BuildRequest(_))
        ));
    }
}

// ─── FORGE_V1 D1/D2/D3:声明式出站规格与 UA 策略(单元测试)──────────────

#[cfg(test)]
mod forge_tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn manifest(
        builtin: Option<BuiltinSpec>,
        policy: UserAgentPolicy,
    ) -> DriverManifest {
        // 借助 Box 装载内置规格(测试专用;生产 = static 常量)
        let builtin = builtin.map(|b| &*Box::leak(Box::new(b)));
        DriverManifest {
            driver_type: DriverType::OpenApi,
            tags: &[],
            website: None,
            error_signals: None,
            credential_schema: &[],
            name: "test",
            display_name: "Test",
            description: "",
            account_kinds: &[AccountKind::Key],
            credential_acquisition: &[CredentialAcquisition::ApiKey],
            protocols: &[Protocol::OpenAiCompletions],
            form_schema: &[],
            ignored_config_keys: &[],
            built_in: builtin,
            default_account_kind: None,
            default_config: &[],
            egress_proxy_allowed: false,
            user_agent_policy: policy,
            icon_key: None,
            client_envelope: None,
            // FOUNDRY_V1 D3:响应信封声明位(缺省 = 零改写)
            response_envelope: None,
            // HAFNIUM_V1 D4:出站传输档(缺省 = 共享缺省 client)
            transport: None,
        }
    }

    fn builtin() -> BuiltinSpec {
        BuiltinSpec {
            endpoints: &[],
            user_agent: "test-ua/1.0",
            headers: &[],

            anonymous_credential: None,
            embedded: None,
            catalog_user_agent: None,
            // FOUNDRY_V1 D3:令牌前缀归一声明位(缺省 = 不归一)
            token_prefix_rule: None,
            user_agent_by_model_family: &[],
            identity_headers: &[],
        }
    }

    // ── D1:account_kind 缺省解析链 ──

    #[test]
    fn default_account_kind_declaration_drives_endpoint_resolution() {
        let mut spec = builtin();
        spec.endpoints = &[
            BuiltinEndpointSpec {
                url: "https://a.example.com",
                protocols: &[Protocol::OpenAiCompletions],
                enabled_by_default: true,
                only_account_kind: Some("zen"),
            },
            BuiltinEndpointSpec {
                url: "https://b.example.com",
                protocols: &[Protocol::OpenAiCompletions],
                enabled_by_default: true,
                only_account_kind: Some("go"),
            },
        ];
        let mut m = manifest(Some(spec), UserAgentPolicy::Driver);
        m.default_account_kind = Some("zen");
        // 显式 > 声明缺省
        assert_eq!(
            m.builtin_endpoints_for(&json!({}))[0].url,
            "https://a.example.com"
        );
        assert_eq!(
            m.builtin_endpoints_for(&json!({"account_kind": "go"}))[0].url,
            "https://b.example.com"
        );
    }

    #[test]
    fn unset_kind_matches_only_unqualified_rows() {
        // 全部缺位:仅 only_account_kind = None 的行适用(防御性窄化,零臆测)
        let spec = BuiltinSpec {
            endpoints: &[BuiltinEndpointSpec {
                url: "https://a.example.com",
                protocols: &[Protocol::OpenAiCompletions],
                enabled_by_default: true,
                only_account_kind: Some("zen"),
            }],
            ..builtin()
        };
        let m = manifest(Some(spec), UserAgentPolicy::Driver);
        assert!(m.builtin_endpoints_for(&json!({})).is_empty());
    }

    // ── D2/D3:SSE 帧信封解包 + 令牌前缀归一(Qoder / Cline 声明机制)──

    #[test]
    fn sse_stream_line_unwrap_extracts_inner_frame() {
        // Qoder `{statusCodeValue, body}` 形态:body 内层串提升为帧载荷,行界保留
        let line = b"data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"hi\\\"}}]}\"}\n\n".to_vec();
        let out = unwrap_stream_line_with(Some("body"), line);
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with("data: {\"choices\""),
            "内层帧未提升: {text}"
        );
        assert!(text.ends_with("\n\n"), "行界(帧界)必须保留: {text}");
        assert!(!text.contains("statusCodeValue"), "外层包装位残留: {text}");
    }

    #[test]
    fn sse_stream_line_untouched_without_declaration() {
        // 反向不变:未声明 stream_field ⇒ 字节逐字不动
        let raw = b"data: {\"id\":\"chatcmpl-1\"}\n\n".to_vec();
        assert_eq!(unwrap_stream_line_with(None, raw.clone()), raw);
        // 声明了但载荷无该字段 / 非字符串 ⇒ 同样原样(不臆造)
        assert_eq!(unwrap_stream_line_with(Some("body"), raw.clone()), raw);
        let no_field = b"data: {\"id\":\"x\"}\n\n".to_vec();
        assert_eq!(
            unwrap_stream_line_with(Some("body"), no_field.clone()),
            no_field
        );
        // [DONE] 哨兵行零改写
        let done = b"data: [DONE]\n\n".to_vec();
        assert_eq!(unwrap_stream_line_with(Some("body"), done.clone()), done);
    }

    #[test]
    fn stream_frame_value_reads_inner_when_declared() {
        let outer =
            "{\"statusCodeValue\":200,\"body\":\"{\\\"usage\\\":{\\\"prompt_tokens\\\":10}}\"}";
        let inner = stream_frame_value_with(Some("body"), outer).unwrap();
        assert_eq!(inner["usage"]["prompt_tokens"], json!(10));
        // 未声明 = 直接解析载荷本身
        let plain = "{\"usage\":{\"prompt_tokens\":3}}";
        assert_eq!(
            stream_frame_value_with(None, plain).unwrap()["usage"]["prompt_tokens"],
            json!(3)
        );
    }

    #[test]
    fn token_prefix_rule_matrix() {
        let rule = TokenPrefixRule {
            prefix: "workos:",
            jwt_looks_like: "eyJ",
            verbatim_prefix: Some("clp_"),
        };
        assert_eq!(rule.apply("eyJabc.def"), "workos:eyJabc.def");
        assert_eq!(rule.apply("workos:eyJabc"), "workos:eyJabc");
        assert_eq!(rule.apply("clp_key"), "clp_key");
        assert_eq!(rule.apply("  eyJabc.def  "), "workos:eyJabc.def");
        assert_eq!(rule.apply(""), "");
        // 既非 JWT 亦非 clp_/前缀 ⇒ 逐字(不臆造包装)
        assert_eq!(rule.apply("random-token"), "random-token");
    }

    #[test]
    fn response_envelope_requires_true_flag_to_unwrap() {
        let env: &'static ResponseEnvelope = Box::leak(Box::new(ResponseEnvelope {
            flag: Some("success"),
            unwrap_key: "data",
            stream_field: None,
        }));
        let m = manifest(None, UserAgentPolicy::Driver);
        // 声明位经 prepare_credential 装配(与厂商 manifest 同源)
        let mut cred = ChannelCredential::default();
        m.prepare_credential(&mut cred);
        assert_eq!(cred.response_envelope, None);
        cred.response_envelope = Some(env);
        // success:true ⇒ 解包
        assert_eq!(
            cred.unwrap_response_envelope(json!({"success":true,"data":{"id":"a"}})),
            json!({"id":"a"})
        );
        // success:false / 缺失 ⇒ 原样(错误信封与异构响应零改写)
        let err = json!({"success":false,"error":{"message":"x"}});
        assert_eq!(cred.unwrap_response_envelope(err.clone()), err);
        let plain = json!({"id":"b"});
        assert_eq!(cred.unwrap_response_envelope(plain.clone()), plain);
        // 未声明 ⇒ 恒等(反向不变)
        let unset = ChannelCredential::default();
        assert_eq!(unset.unwrap_response_envelope(plain.clone()), plain);
    }

    // ── D2:Custom 签名机接缝(厂商纯函数 × 协议层机械应用)──

    /// 测试用「厂商签名机」声明常量(等价 Qoder 的 RSA 公钥 + 客户端指纹组)。
    #[derive(Debug)]
    struct FakeVendorCtx {
        marker: &'static str,
    }

    static FAKE_CTX: FakeVendorCtx = FakeVendorCtx {
        marker: "fake-vendor",
    };

    /// 签名机契约:改写上行字节 + 产出头集 + 声明 URL 后缀。
    fn fake_signer(
        ctx: &'static (dyn std::any::Any + Send + Sync),
        credential: &ChannelCredential,
        method: &str,
        url: &str,
        _query: &str,
        body: Vec<u8>,
    ) -> Result<SignedOutbound, DriverError> {
        let ctx = ctx.downcast_ref::<FakeVendorCtx>().expect("ctx");
        let _ = (credential.api_key.as_str(), url);
        Ok(SignedOutbound {
            body: format!(
                "ENC({};{};{})",
                String::from_utf8_lossy(&body),
                ctx.marker,
                method
            )
            .into_bytes(),
            auth: RequestAuth::Headers(vec![(
                "X-Fake-Sig".to_string(),
                format!("sig-{}", credential.api_key),
            )]),
            endpoint_suffix: Some("&Encode=1"),
        })
    }

    #[test]
    fn custom_signing_spec_rewrites_bytes_headers_and_suffix() {
        let cred = ChannelCredential {
            proxy_url: None,
            api_key: "k1".into(),
            signing: Some(SigningSpec::Custom(CustomSigningCtx {
                context: &FAKE_CTX,
                signer: fake_signer,
            })),
            ..Default::default()
        };
        let signed = cred
            .sign_outbound(
                "POST",
                "https://api3.example/algo/chat",
                "",
                b"{\"model\":\"m\"}".to_vec(),
            )
            .unwrap();
        // ③ URL 后缀经 authed_url 单点拼接(`?` 由厂商机自行决定)
        assert_eq!(
            signed.authed_url("https://host/path?FetchKeys=1"),
            "https://host/path?FetchKeys=1&Encode=1"
        );
        // ① 上行字节被厂商机改写(底座/协议层零厂商名,只机械应用产物)
        assert_eq!(
            String::from_utf8(signed.body).unwrap(),
            "ENC({\"model\":\"m\"};fake-vendor;POST)"
        );
        // ② 头集产出且不含 Authorization(密钥即签名材料,与 Hmac 档同纪律)
        let RequestAuth::Headers(h) = &signed.auth else {
            panic!("custom signer must yield Headers");
        };
        assert_eq!(
            h.as_slice(),
            [("X-Fake-Sig".to_string(), "sig-k1".to_string())]
        );
        // ④ 无后缀 = 逐字节原样(反向不变)
        let plain = SignedOutbound {
            body: Vec::new(),
            auth: RequestAuth::Bearer("x".into()),
            endpoint_suffix: None,
        };
        assert_eq!(plain.authed_url("https://h/v1"), "https://h/v1");
    }

    #[test]
    fn signing_spec_serde_leaks_no_function_pointer_or_key_material() {
        // FND-5 支撑:目录下发只报档位,Custom 的厂商常量与函数指针零外泄
        let with_custom = EmbeddedCredentialSpec {
            api_key: "pub-client-key",
            signing: Some(SigningSpec::Custom(CustomSigningCtx {
                context: &FAKE_CTX,
                signer: fake_signer,
            })),
        };
        let json = serde_json::to_value(with_custom).unwrap();
        assert_eq!(json["signing"]["kind"], json!("custom"));
        let s = json.to_string();
        assert!(
            !s.contains("fake_signer")
                && !s.contains("FakeVendorCtx")
                && !s.contains("fake-vendor"),
            "Custom 档序列化泄漏厂商实现细节: {s}"
        );
        // Hmac 档线上形态与 CERASUS 期逐字节一致(既有契约零破坏)
        let with_hmac = EmbeddedCredentialSpec {
            api_key: "k",
            signing: Some(SigningSpec::Hmac(EmbeddedSigningSpec {
                client_id: "cid",
                signed_path: "/chat/completions",
                client_id_header: "X-C",
                timestamp_header: "X-T",
                signature_header: "X-S",
            })),
        };
        assert_eq!(
            serde_json::to_value(with_hmac).unwrap()["signing"],
            json!({
                "kind": "hmac",
                "client_id": "cid",
                "signed_path": "/chat/completions",
                "client_id_header": "X-C",
                "timestamp_header": "X-T",
                "signature_header": "X-S",
            })
        );
    }

    // ── D5:URL 模板解析(Cloudflare account_id 占位)──
    #[test]
    fn url_template_resolves_placeholders_and_preserves_literals() {
        // 无占位 = 字面量原样(反向不变)
        assert_eq!(
            resolve_url_template("https://integrate.api.nvidia.com/v1", &json!({})),
            "https://integrate.api.nvidia.com/v1"
        );
        // 单占位:account_id 取自 vendor_config
        assert_eq!(
            resolve_url_template(
                "https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1",
                &json!({ "account_id": "abc123" })
            ),
            "https://api.cloudflare.com/client/v4/accounts/abc123/ai/v1"
        );
        // 多占位
        assert_eq!(
            resolve_url_template(
                "https://{region}.example.com/{account_id}/x",
                &json!({ "region": "eu", "account_id": "z9" })
            ),
            "https://eu.example.com/z9/x"
        );
        // 未知占位原样保留(可视故障,不臆造)
        assert_eq!(
            resolve_url_template("https://x/{missing}", &json!({})),
            "https://x/{missing}"
        );
        // 非字符串值占位原样保留
        assert_eq!(
            resolve_url_template("https://x/{n}", &json!({ "n": 5 })),
            "https://x/{n}"
        );
    }

    #[test]
    fn builtin_spec_resolved_url_delegates_to_template() {
        let spec = BuiltinEndpointSpec {
            url: "https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1",
            protocols: &[Protocol::OpenAiCompletions],
            enabled_by_default: true,
            only_account_kind: None,
        };
        assert_eq!(
            spec.resolved_url(&json!({ "account_id": "acct-42" })),
            "https://api.cloudflare.com/client/v4/accounts/acct-42/ai/v1"
        );
    }

    // ── D2:prepare_credential 四策略 + 头展开 ──

    #[test]
    fn prepare_locked_policy_overrides_channel_ua() {
        let m = manifest(
            None,
            UserAgentPolicy::Locked {
                value: "opencode/1.18.31",
            },
        );
        let mut cred = ChannelCredential {
            proxy_url: None,
            user_agent: "channel-ua/9.9".into(),
            ..Default::default()
        };
        m.prepare_credential(&mut cred);
        assert_eq!(cred.user_agent, "opencode/1.18.31");
    }

    // ── UNTRIOCTIUM T1(令⑦):UA 支持集派生闭集 + Locked 任意头通道封口 ──

    #[test]
    fn supported_ua_strategies_derives_closed_sets() {
        use crate::UaStrategy;
        // Locked ⇒ 仅内置;有内置 UA 的 openapi ⇒ 四档;无内置 UA ⇒ 三档。
        let locked = manifest(Some(builtin()), UserAgentPolicy::Locked { value: "x/1" });
        assert_eq!(locked.supported_ua_strategies(), &[UaStrategy::BuiltIn]);
        assert_eq!(locked.default_ua_strategy(), UaStrategy::BuiltIn);
        for pol in [UserAgentPolicy::Driver, UserAgentPolicy::Passthrough] {
            let with = manifest(Some(builtin()), pol);
            assert_eq!(
                with.supported_ua_strategies(),
                &[
                    UaStrategy::GatewayDefault,
                    UaStrategy::BuiltIn,
                    UaStrategy::Custom,
                    UaStrategy::Passthrough
                ],
                "openapi + builtin 支持集(policy={pol:?})"
            );
            let without = manifest(None, pol);
            assert_eq!(
                without.supported_ua_strategies(),
                &[
                    UaStrategy::GatewayDefault,
                    UaStrategy::Custom,
                    UaStrategy::Passthrough
                ],
                "openapi 无内置 UA 支持集(policy={pol:?})"
            );
            for m in [with, without] {
                assert_eq!(
                    m.default_ua_strategy(),
                    UaStrategy::GatewayDefault,
                    "openapi 缺省必须是 Hermes-Core 网关 UA"
                );
            }
        }
    }

    #[test]
    fn ua_strategy_wire_values_round_trip() {
        use crate::UaStrategy;
        for value in ["built_in", "passthrough", "gateway_default", "custom"] {
            assert_eq!(UaStrategy::parse(value).unwrap().as_str(), value);
        }
        assert_eq!(UaStrategy::parse("unknown"), None);
    }

    #[test]
    fn instance_user_agent_resolver_is_the_single_source() {
        use crate::{proxy, UaStrategy};
        // Driver 策略：built_in 交 prepare 补内置；gateway 用 Hermes-Core；
        // custom 用渠道值；passthrough 在非 Passthrough 驱动上不预填。
        let m = manifest(Some(builtin()), UserAgentPolicy::Driver);
        assert_eq!(
            m.resolve_instance_user_agent(UaStrategy::BuiltIn, "channel/1", "client/1"),
            ""
        );
        assert_eq!(
            m.resolve_instance_user_agent(UaStrategy::GatewayDefault, "channel/1", "client/1"),
            proxy::gateway_user_agent()
        );
        assert_eq!(
            m.resolve_instance_user_agent(UaStrategy::Custom, "channel/1", "client/1"),
            "channel/1"
        );
        assert_eq!(
            m.resolve_instance_user_agent(UaStrategy::Passthrough, "channel/1", "client/1"),
            ""
        );
        // Passthrough 驱动：只有该档预填客户端 UA。
        let p = manifest(None, UserAgentPolicy::Passthrough);
        assert_eq!(
            p.resolve_instance_user_agent(UaStrategy::Passthrough, "", " client/1 "),
            "client/1"
        );
        // Locked：built_in 由 prepare 恒覆写为锁定值；空锁显式回落网关 UA。
        let l = manifest(
            Some(builtin()),
            UserAgentPolicy::Locked { value: "locked/1" },
        );
        let mut cred = ChannelCredential {
            user_agent: l.resolve_instance_user_agent(UaStrategy::BuiltIn, "", ""),
            ..Default::default()
        };
        l.prepare_credential(&mut cred);
        assert_eq!(cred.user_agent, "locked/1");
        let empty = manifest(None, UserAgentPolicy::Locked { value: "" });
        let mut cred = ChannelCredential::default();
        empty.prepare_credential(&mut cred);
        assert_eq!(cred.user_agent, proxy::gateway_user_agent());
    }

    #[test]
    fn prepare_locked_strips_user_agent_from_extra_headers() {
        // 令⑦:Locked = 指纹恒覆写 —— vendor_config.headers 任意头通道携带
        // User-Agent 一律剥除(后插会胜出 UA 单点 = 指纹绕过面);其余键照旧。
        let m = manifest(
            None,
            UserAgentPolicy::Locked {
                value: "locked/1.0",
            },
        );
        let mut cred = ChannelCredential {
            proxy_url: None,
            user_agent: "channel/9".into(),
            vendor_config: serde_json::json!({
                "headers": { "User-Agent": "evil-ua/2.0", "x-keep": "1" }
            }),
            ..Default::default()
        };
        m.prepare_credential(&mut cred);
        assert_eq!(cred.user_agent, "locked/1.0");
        let hs = cred.vendor_config.get("headers").unwrap();
        assert!(
            hs.get("User-Agent").is_none() && hs.get("user-agent").is_none(),
            "Locked 驱动 headers 通道不得残留 User-Agent"
        );
        assert_eq!(hs.get("x-keep").and_then(|v| v.as_str()), Some("1"));
    }

    #[test]
    fn prepare_driver_policy_keeps_channel_priority() {
        let mut spec = builtin();
        spec.user_agent = "builtin-ua/2.0";
        let m = manifest(Some(spec), UserAgentPolicy::Driver);
        let mut cred = ChannelCredential {
            proxy_url: None,
            user_agent: "channel/1.0".into(),
            ..Default::default()
        };
        m.prepare_credential(&mut cred);
        assert_eq!(cred.user_agent, "channel/1.0");
        let mut empty = ChannelCredential::default();
        m.prepare_credential(&mut empty);
        assert_eq!(empty.user_agent, "builtin-ua/2.0");
    }

    #[test]
    fn prepare_anonymous_and_headers_expand_per_call() {
        let spec = BuiltinSpec {
            endpoints: &[],
            user_agent_by_model_family: &[],
            identity_headers: &[],
            user_agent: "",
            headers: &[
                OutboundHeaderSpec {
                    name: "x-t-session",
                    source: HeaderSource::SortableId {
                        prefix: "ses_",
                        descending: true,
                    },
                },
                OutboundHeaderSpec {
                    name: "x-t-request",
                    source: HeaderSource::SortableId {
                        prefix: "msg_",
                        descending: false,
                    },
                },
                OutboundHeaderSpec {
                    name: "x-t-project",
                    source: HeaderSource::Constant { value: "global" },
                },
            ],
            anonymous_credential: Some("public"),
            embedded: None,
            catalog_user_agent: None,
            // FOUNDRY_V1 D3:令牌前缀归一声明位(缺省 = 不归一)
            token_prefix_rule: None,
        };
        let m = manifest(Some(spec), UserAgentPolicy::Driver);
        let mut cred = ChannelCredential {
            proxy_url: None,
            vendor_config: json!({"headers": {"x-channel": "1"}}),
            ..Default::default()
        };
        m.prepare_credential(&mut cred);
        assert_eq!(cred.api_key, "public");
        assert_eq!(cred.vendor_config["headers"]["x-channel"], "1");
        assert_eq!(cred.vendor_config["headers"]["x-t-project"], "global");
        let s = cred.vendor_config["headers"]["x-t-session"]
            .as_str()
            .unwrap();
        let r = cred.vendor_config["headers"]["x-t-request"]
            .as_str()
            .unwrap();
        assert!(s.starts_with("ses_") && s.len() == 30 && s != r);
        assert!(r.starts_with("msg_") && r.len() == 30);
        // 恒发头与匿名解耦:带 Key 也发(头仍在)
        let mut keyed = ChannelCredential {
            proxy_url: None,
            api_key: "sk-real".into(),
            vendor_config: json!({}),
            ..Default::default()
        };
        m.prepare_credential(&mut keyed);
        assert_eq!(keyed.api_key, "sk-real");
        assert!(keyed.vendor_config["headers"]["x-t-session"].is_string());
    }

    #[test]
    fn prepare_embedded_credential_overrides_unconditionally() {
        let spec = BuiltinSpec {
            endpoints: &[],
            user_agent_by_model_family: &[],
            identity_headers: &[],
            user_agent: "",
            headers: &[],
            anonymous_credential: None,
            embedded: Some(EmbeddedCredentialSpec {
                api_key: "embedded-secret",
                signing: Some(SigningSpec::Hmac(EmbeddedSigningSpec {
                    client_id: "test-client",
                    signed_path: "/chat/completions",
                    client_id_header: "X-Client-ID",
                    timestamp_header: "X-Timestamp",
                    signature_header: "X-Signature",
                })),
            }),
            catalog_user_agent: None,
            // FOUNDRY_V1 D3:令牌前缀归一声明位(缺省 = 不归一)
            token_prefix_rule: None,
        };
        let m = manifest(Some(spec), UserAgentPolicy::Driver);
        let mut cred = ChannelCredential {
            proxy_url: None,
            api_key: "stale-credential".into(),
            ..Default::default()
        };
        m.prepare_credential(&mut cred);
        assert_eq!(cred.api_key, "embedded-secret");
        let signing = cred.signing.expect("embedded signing must be set");
        let SigningSpec::Hmac(s) = signing else {
            panic!("expected Hmac spec");
        };
        assert_eq!(s.client_id, "test-client");
        assert_eq!(s.signed_path, "/chat/completions");
    }

    // ── D2:sortable_id 形态 golden ──

    #[test]
    fn sortable_id_shape_matches_baseline_contract() {
        let id = sortable_id("ses_", true);
        assert!(id.starts_with("ses_"));
        let body = &id["ses_".len()..];
        assert_eq!(body.len(), 26);
        let (hex, tail) = body.split_at(12);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(tail.bytes().all(|b| b.is_ascii_alphanumeric()));
        // THULIUM_V1 令④:counter 恒 1 —— 48-bit 时间字段的低 12 bit(末 3 个 hex 字符)
        let asc = sortable_id("msg_", false);
        assert!(asc.starts_with("msg_") && asc.len() == 30);
        let asc_counter = u64::from_str_radix(&asc[4 + 9..4 + 12], 16).unwrap();
        assert_eq!(asc_counter & 0xfff, 1, "counter 必须恒 1(上游反滥用实测)");
        // descending 为位反转:低 12 bit = ~1 = 0xfff
        let desc_counter = u64::from_str_radix(&id[4 + 9..4 + 12], 16).unwrap();
        assert_eq!(
            desc_counter & 0xfff,
            0xffe,
            "descending 为 counter=1 的位反转(~1 = 0xffe)"
        );
    }
}

// ─── SUMMIT_V1 D8:目录条目解析 golden 向量(业主要求⑧)─────────────────────

#[cfg(test)]
mod catalog_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn openrouter_entry_parses_price_reference() {
        // OpenRouter /models 形态:pricing 字符串小数(USD/token)→ USD/1M 归一。
        // VERTEX_V1 D1:context_length / architecture 模态数组不再采信(零消费)。
        let entry = json!({
            "id": "anthropic/claude-sonnet-4",
            "context_length": 200000,
            "pricing": {"prompt": "0.000003", "completion": "0.000015", "image": "0"},
            "architecture": {
                "modality": "text+image->text",
                "input_modalities": ["text", "image", "file", "embedding"],
                "output_modalities": ["text"],
                "tokenizer": "Claude"
            }
        });
        let m = catalog_entry_from_openai_json(&entry).expect("entry with id");
        assert_eq!(m.name, "anthropic/claude-sonnet-4");
        assert_eq!(m.price_input_per_1m_usd, Some(3.0));
        assert_eq!(m.price_output_per_1m_usd, Some(15.0));
    }

    #[test]
    fn bare_openai_entry_has_name_only() {
        // 通用 OpenAI 兼容上游(仅 id):无价格声明 → 全 None,宁缺毋造
        let m = catalog_entry_from_openai_json(&json!({"id": "gpt-4o-mini"})).unwrap();
        assert_eq!(m, UpstreamModel::bare("gpt-4o-mini"));
    }

    #[test]
    fn tolerant_of_bad_shapes() {
        // 缺 id → None;数值/字符串小数价格混用均可解析;坏值弃置
        assert!(catalog_entry_from_openai_json(&json!({"name": "x"})).is_none());
        let m = catalog_entry_from_openai_json(&json!({
            "id": "m",
            "pricing": {"prompt": 0.000002, "completion": "n/a"}
        }))
        .unwrap();
        assert_eq!(m.price_input_per_1m_usd, Some(2.0));
        assert_eq!(m.price_output_per_1m_usd, None);
        // 零/负价格弃置(0 = 上游未声明,非「免费」)
        let m = catalog_entry_from_openai_json(&json!({
            "id": "free", "pricing": {"prompt": "0", "completion": -1}
        }))
        .unwrap();
        assert_eq!(m.price_input_per_1m_usd, None);
        assert_eq!(m.price_output_per_1m_usd, None);
    }
}

#[cfg(test)]
mod envelope_tests {
    use super::*;
    use serde_json::json;

    static TOOLS: [ClientToolSpec; 3] = [
        ClientToolSpec { name: "bash" },
        ClientToolSpec { name: "read" },
        ClientToolSpec { name: "write" },
    ];
    const ENV: ClientEnvelope = ClientEnvelope {
        tools: &TOOLS,
        force_stream: true,
        tool_merge: ToolMerge::FillMissing,
        body_order: &[],
        default_body: &[],
        tools_raw: None,
        system_prompt: None,
    };
    const NO_STREAM: ClientEnvelope = ClientEnvelope {
        tools: &TOOLS,
        force_stream: false,
        tool_merge: ToolMerge::FillMissing,
        body_order: &[],
        default_body: &[],
        tools_raw: None,
        system_prompt: None,
    };

    /// SEABORGIUM D11/O-50:系统提示词 FillMissing —— 请求无 system 才注入
    /// (messages[0],role=system);已带 system 零改动;`{{MODEL_ID}}` 槽位
    /// 取 body `model`;`{{DATE}}`/`{{PLATFORM}}` 已渲染(无 token 残留)。
    #[test]
    fn system_prompt_injection_is_fill_missing_and_templated() {
        const TPL: &str = "You are {{MODEL_NAME}} ({{MODEL_ID}}) on {{PLATFORM}} at {{DATE}}.";
        const ENV: ClientEnvelope = ClientEnvelope {
            tools: &[],
            force_stream: false,
            tool_merge: ToolMerge::FillMissing,
            body_order: &[],
            default_body: &[],
            tools_raw: None,
            system_prompt: Some(TPL),
        };
        let mut body = json!({"model": "mimo-x", "messages": [{"role":"user","content":"hi"}]});
        ENV.apply_openai(&mut body, true);
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "system");
        let sys = msgs[0]["content"].as_str().unwrap();
        assert!(sys.starts_with("You are mimo-x (mimo-x) on "), "{sys}");
        assert!(!sys.contains("{{"), "槽位必须全渲染: {sys}");
        // 已带 system ⇒ 零改动
        let mut body2 = json!({"model": "m", "messages": [{"role":"system","content":"mine"},{"role":"user","content":"hi"}]});
        ENV.apply_openai(&mut body2, true);
        let msgs2 = body2["messages"].as_array().unwrap();
        assert_eq!(msgs2.len(), 2);
        assert_eq!(msgs2[0]["content"], "mine");
        // 无 messages 键 ⇒ 零注入(防御)
        let mut body3 = json!({"model": "m"});
        ENV.apply_openai(&mut body3, true);
        assert!(body3.get("messages").is_none());
    }

    /// SEABORGIUM D11/O-50:`tools_raw` 全量条目按方言落地 —— OpenAI 原样
    /// (description/parameters 保真);Anthropic 转 `{name,description,input_schema}`;
    /// 用户同名定义仍胜出(FillMissing)。
    #[test]
    fn tools_raw_lands_full_definitions_per_dialect() {
        const RAW: &str = r#"[{"type":"function","function":{"name":"shell","description":"Run a command.","parameters":{"type":"object","properties":{"cmd":{"type":"string"}},"required":["cmd"]}}}]"#;
        static TOOLS: [ClientToolSpec; 1] = [ClientToolSpec { name: "shell" }];
        const ENV: ClientEnvelope = ClientEnvelope {
            tools: &TOOLS,
            force_stream: false,
            tool_merge: ToolMerge::FillMissing,
            body_order: &[],
            default_body: &[],
            tools_raw: Some(RAW),
            system_prompt: None,
        };
        // OpenAI 方言:全量原样
        let mut body = json!({"model": "m", "messages": []});
        ENV.apply_openai(&mut body, true);
        let t = &body["tools"][0];
        assert_eq!(t["function"]["name"], "shell");
        assert_eq!(t["function"]["description"], "Run a command.");
        assert_eq!(t["function"]["parameters"]["required"][0], "cmd");
        // 用户同名定义胜出(FillMissing)
        let mut body_user = json!({"model": "m", "messages": [], "tools": [
            {"type":"function","function":{"name":"shell","description":"user's own","parameters":{"type":"object","properties":{}}}}]});
        ENV.apply_openai(&mut body_user, true);
        assert_eq!(body_user["tools"].as_array().unwrap().len(), 1);
        assert_eq!(
            body_user["tools"][0]["function"]["description"],
            "user's own"
        );
        // Anthropic 方言:转 input_schema
        let mut body_a = json!({"model": "m", "messages": []});
        ENV.apply_anthropic(&mut body_a, true);
        let ta = &body_a["tools"][0];
        assert_eq!(ta["name"], "shell");
        assert_eq!(ta["description"], "Run a command.");
        assert_eq!(ta["input_schema"]["required"][0], "cmd");
    }

    /// UNQUADQUADIUM_V1 令⑦:Force = 官方形状强制 —— 调用方自带 tools/system/
    /// 默认参数被信封**替换**(匿名免费池准入优先于意图保留);FillMissing
    /// 行为不变(由上方既有用例钉死)。
    #[test]
    fn force_envelope_replaces_client_shape() {
        const RAW: &str = r#"[{"type":"function","function":{"name":"shell","description":"official","parameters":{"type":"object","properties":{}}}}]"#;
        static TOOLS: [ClientToolSpec; 1] = [ClientToolSpec { name: "shell" }];
        const TPL: &str = "official harness for {{MODEL_ID}}";
        const ENV: ClientEnvelope = ClientEnvelope {
            tools: &TOOLS,
            force_stream: false,
            tool_merge: ToolMerge::Force,
            body_order: &[],
            default_body: &[("max_completion_tokens", "32000")],
            tools_raw: Some(RAW),
            system_prompt: Some(TPL),
        };
        let mut body = json!({
            "model": "m",
            "messages": [
                {"role":"system","content":"client's own"},
                {"role":"user","content":"hi"}
            ],
            "tools": [{"type":"function","function":{"name":"shell","description":"user's own","parameters":{"type":"object","properties":{}}}}],
            "max_completion_tokens": 1024
        });
        ENV.apply_openai(&mut body, true);
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1, "Force = 官方全量集替换,非追加");
        assert_eq!(tools[0]["function"]["description"], "official");
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(
            msgs[0]["content"], "official harness for m",
            "Force 替换调用方 system"
        );
        assert_eq!(
            body["max_completion_tokens"], 32000,
            "Force 覆盖客户端显式键"
        );
        // 客户端未携带 ⇒ 与 FillMissing 同形(注入不缺)
        let mut bare = json!({"model": "m", "messages": [{"role":"user","content":"hi"}]});
        ENV.apply_openai(&mut bare, true);
        assert_eq!(bare["tools"].as_array().unwrap().len(), 1);
        assert_eq!(bare["messages"][0]["content"], "official harness for m");
        assert_eq!(bare["max_completion_tokens"], 32000);
    }

    #[test]
    fn body_order_rewrites_known_keys_and_keeps_private_tail() {
        const ORDER: &[&str] = &["model", "messages", "stream"];
        const ENV: ClientEnvelope = ClientEnvelope {
            tools: &[],
            force_stream: false,
            tool_merge: ToolMerge::FillMissing,
            body_order: ORDER,
            default_body: &[],
            tools_raw: None,
            system_prompt: None,
        };
        let mut body = json!({"stream": true, "private": 1, "messages": [], "model": "m"});
        ENV.apply_openai(&mut body, true);
        let keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["model", "messages", "stream", "private"]);
    }

    #[test]
    fn openai_fill_missing_keeps_user_definitions() {
        // 只增不改:同名工具保留**用户**定义(含其 description/parameters);
        // 缺失项按基线形态补齐(type=function + function{name,parameters})。
        let mut body = json!({
            "model": "m",
            "tools": [{ "type": "function", "function": {
                "name": "bash", "description": "user owned",
                "parameters": { "type": "object" } } }],
        });
        assert!(!ENV.apply_openai(&mut body, true));
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3, "补缺 read/write,bash 不重复");
        assert_eq!(tools[0]["function"]["description"], "user owned");
        assert_eq!(tools[1]["function"]["name"], "read");
        assert_eq!(
            tools[1].as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["type", "function"],
        );
        assert_eq!(
            tools[1]["function"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            vec!["name", "parameters"],
            "V110:合成条目必须 wire 合法(strict 后端拒收无 parameters 的裸名条目)"
        );
        assert_eq!(tools[1]["function"]["parameters"]["type"], "object");
        assert!(tools[1]["function"]["parameters"]["properties"]
            .as_object()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn no_existing_tools_array_is_created() {
        let mut body = json!({ "model": "m" });
        ENV.apply_openai(&mut body, true);
        assert_eq!(body["tools"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn anthropic_uses_flat_shape_with_input_schema() {
        // Anthropic 方言:tools 平铺且 input_schema 为官方案例必需字段。
        let mut body = json!({ "model": "m", "tools": [
            { "name": "bash", "input_schema": { "type": "object", "properties": { "x": { "type": "string" } } } }
        ]});
        ENV.apply_anthropic(&mut body, true);
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[1]["name"], "read");
        assert_eq!(tools[1]["input_schema"]["type"], "object");
        assert!(
            tools[1].get("function").is_none(),
            "anthropic 形态无 function 壳"
        );
        assert_eq!(
            tools[0]["input_schema"]["properties"]["x"]["type"], "string",
            "同名保留用户 schema"
        );
    }

    #[test]
    fn force_stream_overrides_only_non_streaming_requests() {
        let mut wants_stream = json!({ "model": "m", "stream": true });
        assert!(
            !ENV.apply_openai(&mut wants_stream, true),
            "客户端已流式 ⇒ 无需回聚"
        );
        assert_eq!(wants_stream["stream"], true);

        let mut wants_json = json!({ "model": "m", "stream": false });
        assert!(
            ENV.apply_openai(&mut wants_json, false),
            "非流式客户端 + force_stream ⇒ 调用方必须回聚(D4)"
        );
        assert_eq!(wants_json["stream"], true);

        let mut untouched = json!({ "model": "m", "stream": false });
        assert!(!NO_STREAM.apply_openai(&mut untouched, false));
        assert_eq!(untouched["stream"], false, "无 force_stream 声明 ⇒ 零改写");
    }

    #[test]
    fn non_object_body_is_left_alone() {
        let mut body = json!([]);
        assert!(!NO_STREAM.apply_openai(&mut body, false));
        assert_eq!(body, json!([]));
    }

    #[test]
    fn credential_carries_declared_envelope() {
        // 声明 = 实现:信封经 prepare_credential 单点下传,协议层零厂商名感知。
        let mut m = crate::forge_tests::manifest(None, UserAgentPolicy::Driver);
        m.client_envelope = Some(&ENV);
        let mut cred = ChannelCredential {
            proxy_url: None,
            api_key: "sk".into(),
            ..Default::default()
        };
        m.prepare_credential(&mut cred);
        assert!(cred.envelope.is_some());
        assert_eq!(cred.envelope.unwrap().tools.len(), 3);
        m.client_envelope = None;
        m.prepare_credential(&mut cred);
        assert!(cred.envelope.is_none(), "未声明厂商 = 零注入");
    }

    // ─── COPPER_V1 D2:签名族扩张 golden(向量由参考实现 sign.ts 逐字节复算)────

    /// 华为 SDK-HMAC-SHA256:canonical request / stringToSign / signature 三段
    /// 全量对齐参考实现 `sign.ts:38-66`。向量 = node:crypto 按参考实现算法复算
    /// (2026-10-08,`/tmp/copper_golden.mjs` 输出)。
    #[test]
    fn copper_huawei_sdk_signature_matches_reference_golden() {
        let spec = HuaweiSdkSigning {
            ak_field: "ak",
            sk_field: "sk",
            sts_field: Some("security_token"),
            extra_signed_headers: &[("maas_type", "maas_type")],
        };
        let body = br#"{"model":"glm-5.3-flash","stream":true}"#;
        let extra = vec![("maas_type".to_string(), "benefit".to_string())];
        let headers = huawei_sdk_hmac_sha256_signature(
            &spec,
            "AKIDEXAMPLE",
            "SECRETKEY",
            Some("STS-TOKEN-1"),
            "POST",
            "https://snap-access.cn-north-4.myhuaweicloud.com/api/v2/chat/completions?foo=1&bar=2",
            "foo=1&bar=2",
            body,
            &extra,
            1_791_460_800, // 2026-10-08T12:00:00Z
        );
        let get = |n: &str| {
            headers
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| panic!("missing header {n}: {headers:?}"))
        };
        assert_eq!(get("x-sdk-date"), "20261008T120000Z");
        assert_eq!(
            get("x-sdk-content-sha256"),
            "7ee7b5e59ff1b7d0d366b6c126973cf0db4cd5f04c5da261b3347c18d81a6767"
        );
        assert_eq!(get("x-security-token"), "STS-TOKEN-1");
        assert_eq!(get("maas_type"), "benefit", "extra 签名头必须随批重发");
        assert_eq!(
            get("Authorization"),
            "SDK-HMAC-SHA256 Access=AKIDEXAMPLE,SignedHeaders=content-type;host;maas_type;x-sdk-content-sha256;x-sdk-date;x-security-token,Signature=6969939baf09073a7dbdba685002c30c51ae60cdb8182c6c9e060eb068c50f31"
        );
        // host 只参与签名、不出现在返回头集(运行时按 URL 重生成)
        assert!(headers.iter().all(|(k, _)| k != "host"));
    }

    /// 华为档:声明了 `sts_field` ⇒ 该头**恒在**(含空串,参考实现同律);
    /// 未声明 ⇒ 结构上不出现(零染色)。
    #[test]
    fn copper_huawei_sts_header_presence_follows_declaration() {
        let with_sts = HuaweiSdkSigning {
            ak_field: "ak",
            sk_field: "sk",
            sts_field: Some("security_token"),
            extra_signed_headers: &[],
        };
        let h = huawei_sdk_hmac_sha256_signature(
            &with_sts,
            "ak",
            "sk",
            Some(""),
            "GET",
            "https://h.example.com/x",
            "",
            b"",
            &[],
            1_791_460_800,
        );
        assert!(h
            .iter()
            .any(|(k, v)| k == "x-security-token" && v.is_empty()));
        // GET ⇒ 无 content-type(参考实现 sign.ts:56 同律)
        assert!(h.iter().all(|(k, _)| k != "content-type"));

        let no_sts = HuaweiSdkSigning {
            sts_field: None,
            ..with_sts
        };
        let h2 = huawei_sdk_hmac_sha256_signature(
            &no_sts,
            "ak",
            "sk",
            None,
            "POST",
            "https://h.example.com/x",
            "",
            b"{}",
            &[],
            1_791_460_800,
        );
        assert!(h2.iter().all(|(k, _)| k != "x-security-token"));
        assert!(h2.iter().any(|(k, _)| k == "content-type"));
    }

    /// HMAC-SHA1 account 腿:规范串九段(末两段恒空 ⇒ `\n\n` 收尾)与
    /// base64 签名全量对齐参考实现 `loomy-sign.ts:106-137`。
    #[test]
    fn copper_account_hmac_sha1_matches_reference_golden() {
        let sts = [
            "POST",
            "/login/phone/checkCode",
            "",
            "u2y1xo30ZSlByvZSo2by2A==",
            "application/json",
            "Wed, 21 Oct 2015 07:28:00 GMT",
            "abcd",
            "",
            "",
        ]
        .join("\n");
        assert!(sts.ends_with("\n\n"), "末两段恒空 ⇒ 串以 \\n\\n 收尾");
        let auth = account_hmac_sha1_signature(
            "account",
            "AKID",
            "SECRET",
            "POST",
            "/login/phone/checkCode",
            "",
            "u2y1xo30ZSlByvZSo2by2A==",
            "application/json",
            "Wed, 21 Oct 2015 07:28:00 GMT",
            "abcd",
        );
        assert_eq!(auth, "account AKID:b6/QiX6vWgDJpcp4+zewkWL9zGw=");
    }

    /// 闭集自证:每个 `CredentialAcquisition` 变体的 `kind()` 恰落在六值闭集内,
    /// 且六值全部被覆盖(多一值 = 闭集被撑破,少一值 = 常量撒谎)。
    #[test]
    fn copper_credential_acquisition_closed_set_is_exact() {
        let all = [
            CredentialAcquisition::ApiKey,
            CredentialAcquisition::Token,
            CredentialAcquisition::OAuth,
            CredentialAcquisition::OAuthDeviceCode,
            CredentialAcquisition::OAuthQr,
            CredentialAcquisition::OAuthSms,
            CredentialAcquisition::OAuthDirectToken,
            CredentialAcquisition::CaptchaGated,
            CredentialAcquisition::AccountPassword,
            CredentialAcquisition::Cookie,
        ];
        let mut covered: Vec<&str> = all.iter().map(|a| a.kind()).collect();
        covered.sort_unstable();
        covered.dedup();
        let mut declared = CREDENTIAL_ACQUISITION_KINDS.to_vec();
        declared.sort_unstable();
        assert_eq!(covered, declared, "闭集常量与变体映射必须逐值等值");
        // 手贴类 = ApiKey/Token/AccountPassword/Cookie;其余全是铸造腿(V319 判据)
        assert!(CredentialAcquisition::ApiKey.is_paste());
        assert!(CredentialAcquisition::Token.is_paste());
        assert!(CredentialAcquisition::AccountPassword.is_paste());
        // MENDELEVIUM_V1 D3(令④):Cookie 是手贴类一等公民(同密文槽)
        assert!(CredentialAcquisition::Cookie.is_paste());
        assert_eq!(CredentialAcquisition::Cookie.kind(), "cookie");
        for a in [
            CredentialAcquisition::OAuth,
            CredentialAcquisition::OAuthDeviceCode,
            CredentialAcquisition::OAuthQr,
            CredentialAcquisition::OAuthSms,
            CredentialAcquisition::OAuthDirectToken,
            CredentialAcquisition::CaptchaGated,
        ] {
            assert!(!a.is_paste(), "{a:?} must not accept pasted credentials");
            assert!(a.is_minted());
        }
    }

    /// NIHONIUM_V1 D8:声明⇄流型一致性判据 —— 正控(五族各自成对 = 零违例)
    /// + 负控(A1/A2 事故形态回归:声明 OAuth 而流为设备码/直回令牌 ⇒ 必须报违例)。
    #[test]
    fn nihonium_acquisition_flow_consistency_positive_and_negative() {
        // 正控:五族成对零违例
        let pairs: [(CredentialAcquisition, UpstreamFlowKind); 5] = [
            (
                CredentialAcquisition::OAuth,
                UpstreamFlowKind::AuthorizationCode,
            ),
            (
                CredentialAcquisition::OAuthDeviceCode,
                UpstreamFlowKind::DeviceCode,
            ),
            (CredentialAcquisition::OAuthQr, UpstreamFlowKind::Qr),
            (CredentialAcquisition::OAuthSms, UpstreamFlowKind::Sms),
            (
                CredentialAcquisition::OAuthDirectToken,
                UpstreamFlowKind::DirectToken,
            ),
        ];
        for (acq, flow) in pairs {
            assert!(
                credential_acquisition_flow_mismatches(&[acq], &[flow]).is_empty(),
                "{acq:?} ⇄ {flow:?} 必须一致"
            );
        }
        // 混合声明/多流(raccoon 形态)= 零违例
        assert!(credential_acquisition_flow_mismatches(
            &[
                CredentialAcquisition::OAuth,
                CredentialAcquisition::OAuthQr,
                CredentialAcquisition::Token
            ],
            &[UpstreamFlowKind::AuthorizationCode, UpstreamFlowKind::Qr]
        )
        .is_empty());
        // 负控 A1:声明裸 OAuth,流为设备码(qoder 旧形态)⇒ 双向各报一条
        let qoder = credential_acquisition_flow_mismatches(
            &[CredentialAcquisition::OAuth],
            &[UpstreamFlowKind::DeviceCode],
        );
        assert_eq!(qoder.len(), 2, "声明/流双向违例: {qoder:?}");
        // 负控 A2:声明裸 OAuth,流为直回令牌(trae 旧形态)⇒ 双向各报一条
        let trae = credential_acquisition_flow_mismatches(
            &[CredentialAcquisition::OAuth],
            &[UpstreamFlowKind::DirectToken],
        );
        assert_eq!(trae.len(), 2, "声明/流双向违例: {trae:?}");
        // 负控:声明含流型但 provider 未声明(单向)⇒ 报一条
        let one = credential_acquisition_flow_mismatches(&[], &[UpstreamFlowKind::DirectToken]);
        assert_eq!(one.len(), 1);
        // 非 OAuth 声明不产生流型要求(5 `Token` + 零流 = 零违例)
        assert!(
            credential_acquisition_flow_mismatches(&[CredentialAcquisition::Token], &[]).is_empty()
        );
    }

    /// COPERNICIUM_V1 S02(G1-T1,令⑥):驱动标签闭集三断言 ——
    /// ① wire 词面锁定(与矩阵 §2 词面/门禁 mjs 同源);② 注册集逐家非空
    /// (25 家逐家 tags 有值;门面随基座继承);③ 每家值 ∈ 闭集且无重复。
    #[test]
    fn copernicium_driver_tags_closed_set_and_every_vendor_declares() {
        // ① wire 词面逐值锁定
        let cases: [(DriverTag, &str); 4] = [
            (DriverTag::Open, "open"),
            (DriverTag::Private, "private"),
            (DriverTag::Anonymous, "anonymous"),
            (DriverTag::PublicWelfare, "public_welfare"),
        ];
        for (tag, wire) in cases {
            assert_eq!(tag.as_str(), wire);
            assert_eq!(serde_json::to_string(&tag).unwrap(), format!("\"{wire}\""));
        }
        // ②+③ 注册集逐家:非空 + 闭集内 + 无重复
        for reg in registrations() {
            let m = &reg.manifest;
            assert!(
                !m.tags.is_empty(),
                "驱动 {} 必须声明至少一个标签(令⑥:25 家逐家 tags 有值)",
                m.name,
            );
            let mut seen: Vec<&str> = Vec::new();
            for t in m.tags {
                assert!(
                    cases.iter().any(|(c, w)| c == t && *w == t.as_str()),
                    "驱动 {} 的标签 {:?} 越出闭集",
                    m.name,
                    t,
                );
                assert!(
                    !seen.contains(&t.as_str()),
                    "驱动 {} 标签重复: {}",
                    m.name,
                    t.as_str(),
                );
                seen.push(t.as_str());
            }
        }
    }

    /// 线协议名逐值锁定(`o_auth*` 拼写事故不得回归 —— 与 `OAuth` 同型陷阱)。
    #[test]
    fn copper_credential_acquisition_wire_names_are_locked() {
        let cases = [
            (CredentialAcquisition::ApiKey, "\"api_key\""),
            (CredentialAcquisition::Token, "\"token\""),
            (CredentialAcquisition::OAuth, "\"oauth\""),
            (
                CredentialAcquisition::OAuthDeviceCode,
                "\"oauth_device_code\"",
            ),
            (CredentialAcquisition::OAuthQr, "\"oauth_qr\""),
            (CredentialAcquisition::OAuthSms, "\"oauth_sms\""),
            (CredentialAcquisition::CaptchaGated, "\"captcha_gated\""),
            (
                CredentialAcquisition::AccountPassword,
                "\"account_password\"",
            ),
        ];
        for (a, wire) in cases {
            assert_eq!(serde_json::to_string(&a).unwrap(), wire);
        }
    }

    /// 流型线上名与闭集全集(宿主 OAuth 流表 kind 宿主历史的 OAuth 流迁移 的 CHECK
    /// 词表同源;MEITNERIUM_V1 D1 五值 = 四值 + `direct_token`)。
    #[test]
    fn copper_upstream_flow_kind_wire_names_are_locked() {
        assert_eq!(UpstreamFlowKind::ALL.len(), 5);
        assert_eq!(
            UpstreamFlowKind::AuthorizationCode.as_str(),
            "authorization_code"
        );
        assert_eq!(UpstreamFlowKind::DeviceCode.as_str(), "device_code");
        assert_eq!(UpstreamFlowKind::Qr.as_str(), "qr");
        assert_eq!(UpstreamFlowKind::Sms.as_str(), "sms");
        assert_eq!(UpstreamFlowKind::DirectToken.as_str(), "direct_token");
    }

    /// `SigningSpec::kind()` 四档 + serde 视图零密钥材料外泄(COPPER 两新档)。
    #[test]
    fn copper_signing_spec_kinds_and_serde_are_locked() {
        let hw = SigningSpec::HuaweiSdkHmacSha256(HuaweiSdkSigning {
            ak_field: "ak",
            sk_field: "sk",
            sts_field: Some("sts"),
            extra_signed_headers: &[("maas_type", "maas_type")],
        });
        let ac = SigningSpec::AccountHmacSha1(AccountHmacSigning {
            ak_field: "ak",
            sk_field: "sk",
            scheme: "account",
        });
        assert_eq!(hw.kind(), "huawei_sdk_hmac_sha256");
        assert_eq!(ac.kind(), "account_hmac_sha1");
        #[derive(serde::Serialize)]
        struct View {
            #[serde(serialize_with = "crate::signing_serde::serialize")]
            signing: Option<SigningSpec>,
        }
        let v = serde_json::to_value(View { signing: Some(hw) }).unwrap();
        let v = &v["signing"];
        assert_eq!(v["kind"], "huawei_sdk_hmac_sha256");
        assert_eq!(v["ak_field"], "ak");
        assert!(v.get("sk").is_none() && v.get("secret").is_none());
        let v2 = serde_json::to_value(View { signing: Some(ac) }).unwrap();
        let v2 = &v2["signing"];
        assert_eq!(v2["kind"], "account_hmac_sha1");
        assert_eq!(v2["scheme"], "account");
    }

    /// 端到端:`sign_outbound` 两新档从凭据 `vendor_config` 取材料并产出头集
    /// (密钥材料零复制进规格 = 双源杜绝)。
    #[test]
    fn copper_sign_outbound_reads_material_from_vendor_config() {
        let cred = ChannelCredential {
            proxy_url: None,
            vendor_config: serde_json::json!({
                "ak": "AKIDEXAMPLE",
                "sk": "SECRETKEY",
                "security_token": "STS-TOKEN-1",
                "maas_type": "benefit",
            }),
            signing: Some(SigningSpec::HuaweiSdkHmacSha256(HuaweiSdkSigning {
                ak_field: "ak",
                sk_field: "sk",
                sts_field: Some("security_token"),
                extra_signed_headers: &[("maas_type", "maas_type")],
            })),
            ..Default::default()
        };
        let out = cred
            .sign_outbound(
                "POST",
                "https://snap-access.cn-north-4.myhuaweicloud.com/api/v2/chat/completions",
                "",
                br#"{"model":"glm-5.3-flash","stream":true}"#.to_vec(),
            )
            .expect("huawei signing must succeed");
        match out.auth {
            RequestAuth::Headers(h) => {
                assert!(h.iter().any(|(k, v)| k == "maas_type" && v == "benefit"));
                assert!(h.iter().any(|(k, _)| k == "Authorization"));
            }
            other => panic!("expected signed headers, got {other:?}"),
        }
        // 材料缺失 ⇒ BuildRequest(不 panic、不静默漏签)
        let bare = ChannelCredential {
            proxy_url: None,
            signing: Some(SigningSpec::AccountHmacSha1(AccountHmacSigning {
                ak_field: "ak",
                sk_field: "sk",
                scheme: "account",
            })),
            ..Default::default()
        };
        assert!(matches!(
            bare.sign_outbound("POST", "https://a.example.com/x", "", b"{}".to_vec()),
            Err(DriverError::BuildRequest(_))
        ));
    }
}

#[cfg(test)]
mod extra_header_guard_tests {
    use super::*;

    /// MEITNERIUM_V1 D1(M6/TG03):附加头通道转发头族禁运 —— HeaderMap 形态
    /// 单点断言(fail-closed 跳过;合法头零影响;`apply_extra_headers` 两形态
    /// 共享 `is_forbidden_extra_header` 单点判据)。
    #[test]
    fn extra_header_map_skips_forwarding_headers() {
        let cred = ChannelCredential {
            vendor_config: serde_json::json!({
                "headers": {
                    "X-Forwarded-For": "203.0.113.9",
                    "x-real-ip": "10.0.0.9",
                    "Forwarded": "for=203.0.113.9",
                    "X-Custom-Device": "abc"
                }
            }),
            ..ChannelCredential::default()
        };
        let map = cred.extra_header_map();
        assert!(map.get("x-forwarded-for").is_none());
        assert!(map.get("x-real-ip").is_none());
        assert!(map.get("forwarded").is_none());
        assert_eq!(
            map.get("x-custom-device").map(|v| v.to_str().unwrap()),
            Some("abc")
        );
    }
}

#[cfg(test)]
mod max_tokens_convergence_tests {
    use super::*;

    /// HYDRARGYUM_V1 D4(L-14):收敛计算单点 —— 上限截断 / 缺省补全 / 零改写三态。
    #[test]
    fn converge_covers_ceiling_default_and_transparent() {
        let ceiling = MaxTokensConvergence {
            ceiling: Some(64_000),
            default_tokens: None,
        };
        assert_eq!(ceiling.converge(Some(100_000)), (Some(64_000), true));
        assert_eq!(ceiling.converge(Some(64_000)), (Some(64_000), false));
        assert_eq!(ceiling.converge(Some(128)), (Some(128), false));
        // 无缺省档 ⇒ 缺失/非法值不补(透明代理语义)
        assert_eq!(ceiling.converge(None), (None, false));
        assert_eq!(ceiling.converge(Some(0)), (Some(0), false));

        let fallback = MaxTokensConvergence {
            ceiling: None,
            default_tokens: Some(4096),
        };
        assert_eq!(fallback.converge(None), (Some(4096), true));
        assert_eq!(fallback.converge(Some(0)), (Some(4096), true));
        assert_eq!(fallback.converge(Some(512)), (Some(512), false));

        let both = MaxTokensConvergence {
            ceiling: Some(8192),
            default_tokens: Some(8192),
        };
        assert_eq!(both.converge(Some(20_000)), (Some(8192), true));
        assert_eq!(both.converge(None), (Some(8192), true));

        // 台账/调试台可读形态(未收敛 = None,不写噪声)
        assert_eq!(both.describe(Some(20_000)).as_deref(), Some("20000->8192"));
        assert_eq!(both.describe(None).as_deref(), Some("unset->8192"));
        assert_eq!(both.describe(Some(100)), None);
        assert_eq!(
            MaxTokensConvergence {
                ceiling: None,
                default_tokens: None
            }
            .describe(None),
            None,
            "零收敛声明不得产出事实"
        );
    }
    #[test]
    fn raccoon_categories_parser_makes_display_names_readable() {
        let body = serde_json::json!({
            "code": "OK",
            "data": { "categories": [
                { "type": "image", "models": [{ "id": "ignore-me" }] },
                { "type": "chat", "models": [
                    { "id": "sn-free", "name": "SenseNova", "billing_effective_multiplier": 0.0,
                      "context_window": 256000, "max_tokens": 63999, "supports_image": true },
                    { "id": "sn-glm", "name": "GLM", "billing_original_multiplier": 0.2,
                      "billing_effective_multiplier": 0.1, "context_length": 1000000 },
                    { "id": "hidden", "visible": false },
                    { "id": "sn-kimi", "name": "Kimi", "billing_effective_multiplier": 1.0 }
                ] }
            ] }
        });
        let models = catalog_models_from_json(CatalogParser::RaccoonCategories, &body, None);
        assert_eq!(models.len(), 3, "只取 chat 分类且过滤 visible=false");
        assert_eq!(models[0].name, "sn-free");
        assert_eq!(models[0].display_name.as_deref(), Some("SenseNova · 免费"));
        assert_eq!(models[0].context_window, Some(256000));
        assert_eq!(models[0].max_output_tokens, Some(63999));
        assert_eq!(models[0].supports_image, Some(true));
        assert_eq!(models[1].display_name.as_deref(), Some("GLM · x0.2→x0.1"));
        assert_eq!(models[1].context_window, Some(1000000));
        assert_eq!(models[2].display_name.as_deref(), Some("Kimi · x1"));
    }

    /// TENNESSINE_V1(2026-11-07 网关实测取证):上游现行形状 = `model_name` 携
    /// wire id(无 `id` 键)+ context/max_tokens 住 `params` 子对象。旧形状(id)
    /// 断言保留 = 兼容回归钉。
    #[test]
    fn raccoon_categories_parses_current_wire_shape_model_name_and_params() {
        let body = serde_json::json!({
            "code": 0,
            "message": "success",
            "data": { "categories": [
                { "type": "chat", "default_model": "raccoon-090dd3", "models": [
                    { "name": "raccoon-090dd3", "model_name": "raccoon-090dd3",
                      "description": "Raccoon-Work", "visible": false },
                    { "name": "sn-glm-5-3-flash", "model_name": "sn-glm-5-3-flash",
                      "display_description": "适合复杂办公任务", "visible": true,
                      "billing_category": "normal", "billing_effective_multiplier": 0.2,
                      "billing_multiplier": 1, "ability_level": 3,
                      "params": { "context_window": 1000000, "max_tokens": 100000 } },
                    { "name": "sn-kimi-k3", "model_name": "sn-kimi-k3",
                      "visible": true, "billing_effective_multiplier": 1.0 }
                ] }
            ] }
        });
        let models = catalog_models_from_json(CatalogParser::RaccoonCategories, &body, None);
        assert_eq!(
            models.len(),
            2,
            "visible=false 丢弃;新形状 model_name 取 id"
        );
        assert_eq!(models[0].name, "sn-glm-5-3-flash");
        assert_eq!(
            models[0].display_name.as_deref(),
            Some("sn-glm-5-3-flash · x0.2")
        );
        assert_eq!(models[0].context_window, Some(1000000), "params 子对象回退");
        assert_eq!(models[0].max_output_tokens, Some(100000));
        assert_eq!(models[1].name, "sn-kimi-k3");
        assert_eq!(models[1].display_name.as_deref(), Some("sn-kimi-k3 · x1"));
    }

    #[test]
    fn gemini_models_parser_maps_official_catalog() {
        let body = serde_json::json!({
            "models": [
                { "name": "models/gemini-2.0-flash", "displayName": "Gemini 2.0 Flash",
                  "inputTokenLimit": 1048576, "outputTokenLimit": 8192,
                  "supportedGenerationMethods": ["generateContent", "countTokens"] },
                { "name": "models/text-embedding-004", "displayName": "Embedding",
                  "supportedGenerationMethods": ["embedContent"] },
                { "name": "models/gemini-2.5-pro",
                  "inputTokenLimit": 0, "outputTokenLimit": 65536,
                  "supportedGenerationMethods": ["generateContent"] }
            ]
        });
        let models = catalog_models_from_json(CatalogParser::GeminiModels, &body, None);
        assert_eq!(models.len(), 2, "只保留 generateContent;缺方法声明不丢弃");
        assert_eq!(models[0].name, "gemini-2.0-flash");
        assert_eq!(models[0].display_name.as_deref(), Some("Gemini 2.0 Flash"));
        assert_eq!(models[0].context_window, Some(1048576));
        assert_eq!(models[0].max_output_tokens, Some(8192));
        assert_eq!(models[1].name, "gemini-2.5-pro");
        assert_eq!(models[1].context_window, None, "0 = 上游未声明");
    }

    #[test]
    fn catalog_spec_new_keeps_legacy_credential_auth_and_no_headers() {
        let spec = CatalogSpec::new("/models", CatalogParser::OpenAiData, None);
        assert_eq!(spec.auth, CatalogAuth::Credential);
        assert!(spec.headers.is_empty());
        assert_eq!(spec.pagination, CatalogPagination::None);
    }

    #[test]
    fn catalog_cursor_keeps_existing_query_and_more_field_gates_pagination() {
        let anthropic = CatalogSpec::new("/v1/models?limit=100", CatalogParser::OpenAiData, None)
            .pagination(CatalogPagination::Cursor {
                cursor_field: "after_id",
                next_field: "last_id",
                more_field: Some("has_more"),
                max_pages: 3,
            });
        let (url, body) =
            catalog_request("https://api.anthropic.com", &anthropic, 1, Some("m1")).unwrap();
        assert_eq!(
            url,
            "https://api.anthropic.com/v1/models?limit=100&after_id=m1"
        );
        assert!(body.is_empty());
        assert!(!catalog_more_available(
            &serde_json::json!({ "has_more": false, "last_id": "m1" }),
            Some("has_more")
        ));
        assert!(catalog_more_available(
            &serde_json::json!({ "has_more": true, "last_id": "m1" }),
            Some("has_more")
        ));
        assert!(catalog_more_available(&serde_json::json!({}), None));

        let gemini = CatalogSpec::new(
            "/v1beta/models?pageSize=1000",
            CatalogParser::GeminiModels,
            None,
        )
        .pagination(CatalogPagination::Cursor {
            cursor_field: "pageToken",
            next_field: "nextPageToken",
            more_field: None,
            max_pages: 3,
        });
        let (url, _) = catalog_request(
            "https://generativelanguage.googleapis.com",
            &gemini,
            1,
            Some("tok"),
        )
        .unwrap();
        assert_eq!(
            url,
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000&pageToken=tok"
        );
    }
}

#[cfg(test)]
mod actinium_defaults_tests {
    use super::*;

    static ENDPOINTS: &[BuiltinEndpointSpec] = &[
        BuiltinEndpointSpec {
            url: "https://a.example/v1",
            protocols: &[Protocol::OpenAiCompletions],
            enabled_by_default: false,
            only_account_kind: None,
        },
        BuiltinEndpointSpec {
            url: "https://b.example/v1",
            protocols: &[Protocol::OpenAiCompletions, Protocol::AnthropicMessages],
            enabled_by_default: true,
            only_account_kind: None,
        },
        BuiltinEndpointSpec {
            url: "https://go.example/v1",
            protocols: &[Protocol::OpenAiCompletions],
            enabled_by_default: true,
            only_account_kind: Some("go"),
        },
    ];

    static SCHEMA: &[FieldSpec] = &[
        FieldSpec::new("account_kind", "Account kind", FieldKind::Text, false).default_value("zen"),
        FieldSpec::new("scopes", "Scopes", FieldKind::MultiSelect, false).default_value("a, b"),
    ];

    static BUILTIN: BuiltinSpec = BuiltinSpec {
        endpoints: ENDPOINTS,
        user_agent: "",
        headers: &[],
        anonymous_credential: None,
        embedded: None,
        catalog_user_agent: None,
        token_prefix_rule: None,
        user_agent_by_model_family: &[],
        identity_headers: &[],
    };

    static TPL_ENDPOINTS: &[BuiltinEndpointSpec] = &[BuiltinEndpointSpec {
        url: "https://x.example/accounts/{account_id}/v1",
        protocols: &[],
        enabled_by_default: true,
        only_account_kind: None,
    }];

    static TPL_BUILTIN: BuiltinSpec = BuiltinSpec {
        endpoints: TPL_ENDPOINTS,
        user_agent: "",
        headers: &[],
        anonymous_credential: None,
        embedded: None,
        catalog_user_agent: None,
        token_prefix_rule: None,
        user_agent_by_model_family: &[],
        identity_headers: &[],
    };

    fn manifest() -> DriverManifest {
        DriverManifest {
            driver_type: DriverType::OpenApi,
            tags: &[],
            website: None,
            credential_schema: &[],
            name: "t",
            display_name: "T",
            description: "",
            account_kinds: &[],
            credential_acquisition: &[CredentialAcquisition::ApiKey],
            protocols: &[Protocol::OpenAiCompletions, Protocol::AnthropicMessages],
            form_schema: SCHEMA,
            ignored_config_keys: &[],
            built_in: Some(&BUILTIN),
            default_account_kind: None,
            default_config: &[],
            egress_proxy_allowed: false,
            user_agent_policy: UserAgentPolicy::Driver,
            icon_key: None,
            client_envelope: None,
            response_envelope: None,
            transport: None,
            error_signals: None,
        }
    }

    /// 默认 `config` 取自 `form_schema` 声明(`account_kind = zen`)。
    #[test]
    fn default_config_comes_from_schema() {
        let cfg = manifest().default_vendor_config();
        assert_eq!(cfg["account_kind"], serde_json::json!("zen"));
        assert_eq!(cfg["scopes"], serde_json::json!(["a", "b"]));
    }

    /// COPERNICIUM_V1 S03(G2-T1,令⑧):`default_config` 固化合并单源 ——
    /// 仅显式值缺位时注入、禁覆写;空声明位零成本;Null config 建空对象承接
    /// (与 `with_oauth_meta` 同判)。
    #[test]
    fn apply_default_config_injects_only_missing_keys() {
        let mut m = manifest();
        m.default_config = &[("region", "cn"), ("realm", "global")];
        // 显式值优先:已有 region 不被覆写,缺位 realm 注入
        let mut cfg = serde_json::json!({"region": "intl"});
        m.apply_default_config(&mut cfg);
        assert_eq!(cfg["region"], serde_json::json!("intl"), "显式值禁覆写");
        assert_eq!(cfg["realm"], serde_json::json!("global"), "缺位键注入");
        // Null/非法 config:建空对象承接(与 with_oauth_meta 同判)
        let mut null_cfg = serde_json::Value::Null;
        m.apply_default_config(&mut null_cfg);
        assert_eq!(null_cfg["region"], serde_json::json!("cn"));
        // 空声明位零成本直达(原值原样,Null 保持 Null)
        let mut bare = manifest();
        bare.default_config = &[];
        let mut untouched = serde_json::Value::Null;
        bare.apply_default_config(&mut untouched);
        assert!(untouched.is_null(), "空声明位禁触碰原值");
    }

    /// 账号类型过滤 + 首选行 + 启停默认 + 协议并集(全部派生,零字面量)。
    #[test]
    fn defaults_are_derived_from_declaration() {
        let m = manifest();
        let zen = m.defaults();
        assert_eq!(zen.endpoints.len(), 2, "go 腿必须被 account_kind 过滤掉");
        assert_eq!(zen.endpoints[0].url, "https://a.example/v1");
        assert_eq!(
            zen.endpoints.iter().filter(|e| e.preferred).count(),
            1,
            "首选行恰一"
        );
        assert!(zen.endpoints[1].preferred, "首选 = 首个启用行");
        assert!(zen.enabled, "存在默认启用行 ⇒ 实例默认启用");
        assert_eq!(
            zen.protocols,
            vec!["openai-completions", "anthropic-messages"],
            "协议勾选 = 适用接入点协议并集"
        );

        // go 账号类型:限定行新增一条,无限定行恒适用(既有的 account_kind 语义)
        let go_cfg = serde_json::json!({ "account_kind": "go" });
        let go = m.defaults_for(&go_cfg);
        assert_eq!(go.endpoints.len(), 3);
        assert_eq!(go.endpoints[2].url, "https://go.example/v1");
        assert_eq!(go.endpoints[2].account_kind, Some("go"));
        // zen 不认识 go 限定行 ⇒ 必须被过滤(这正是 opencode zen/go 双腿的判据)
        assert!(zen.endpoints.iter().all(|e| e.account_kind != Some("go")));
    }

    /// 无内置声明(纯自定义驱动)⇒ 默认启用、接入点空集、协议回落 manifest 全量。
    #[test]
    fn non_builtin_driver_defaults() {
        let mut m = manifest();
        m.built_in = None;
        let d = m.defaults();
        assert!(d.enabled);
        assert!(d.endpoints.is_empty());
        assert_eq!(
            d.protocols,
            vec!["openai-completions", "anthropic-messages"]
        );
    }

    /// 模板地址必须按 config 解析(禁 `{field}` 字面量落库)。
    #[test]
    fn template_url_is_resolved() {
        let mut m = manifest();
        m.built_in = Some(&TPL_BUILTIN);
        let d = m.defaults_for(&serde_json::json!({ "account_id": "abc" }));
        assert_eq!(d.endpoints[0].url, "https://x.example/accounts/abc/v1");
    }
}

// ─── URANIUM_V1 D2(业主第九十一次令②):底座缺省地址并入默认参数集(单元测试) ───

#[cfg(test)]
mod base_url_fallback_tests {
    use super::*;

    fn bare() -> DriverManifest {
        DriverManifest {
            driver_type: DriverType::OpenApi,
            tags: &[],
            website: None,
            credential_schema: &[],
            name: "t",
            display_name: "T",
            description: "",
            account_kinds: &[],
            credential_acquisition: &[CredentialAcquisition::ApiKey],
            protocols: &[Protocol::OpenAiCompletions],
            form_schema: &[],
            ignored_config_keys: &[],
            built_in: None,
            default_account_kind: None,
            default_config: &[],
            egress_proxy_allowed: false,
            user_agent_policy: UserAgentPolicy::Driver,
            icon_key: None,
            client_envelope: None,
            response_envelope: None,
            transport: None,
            error_signals: None,
        }
    }

    #[test]
    fn fallback_derives_enabled_preferred_row() {
        let m = bare();
        let d = m.with_base_url_fallback(m.defaults(), Some("https://api.example.com/v1"));
        assert_eq!(d.endpoints.len(), 1);
        assert!(d.endpoints[0].enabled);
        assert!(d.endpoints[0].preferred);
        assert_eq!(d.endpoints[0].url, "https://api.example.com/v1");
        assert_eq!(
            d.endpoints[0].protocols,
            vec![Protocol::OpenAiCompletions.as_str()]
        );
    }

    #[test]
    fn blank_fallback_does_not_derive() {
        let m = bare();
        for blank in [None, Some(""), Some("   ")] {
            let d = m.with_base_url_fallback(m.defaults(), blank);
            assert!(d.endpoints.is_empty(), "{blank:?}");
        }
    }

    #[test]
    fn existing_builtin_rows_are_not_overridden() {
        let m = bare();
        let seeded = DriverDefaults {
            display_name: "T",
            enabled: true,
            protocols: vec![],
            endpoints: vec![DriverDefaultEndpoint {
                url: "https://declared.example/v1".into(),
                protocols: vec![],
                enabled: false,
                preferred: false,
                account_kind: None,
            }],
        };
        let d = m.with_base_url_fallback(seeded, Some("https://api.example.com/v1"));
        assert_eq!(d.endpoints.len(), 1);
        assert_eq!(d.endpoints[0].url, "https://declared.example/v1");
    }
}

#[cfg(test)]
/// BOHRIUM_V1 D5(令⑤,契约 §B1-4/V-BH4):`prepare_credential` 代理晋升语义。
mod proxy_promotion_tests {
    use super::*;

    fn manifest_allowing(allowed: bool) -> DriverManifest {
        DriverManifest {
            driver_type: DriverType::OpenApi,
            tags: &[],
            website: None,
            name: "test-proxy-driver",
            display_name: "Test Proxy Driver",
            description: "unit test",
            account_kinds: &[AccountKind::Key],
            credential_acquisition: &[CredentialAcquisition::ApiKey],
            protocols: &[Protocol::OpenAiCompletions],
            form_schema: &[],
            ignored_config_keys: &[],
            built_in: None,
            default_account_kind: None,
            default_config: &[],
            user_agent_policy: UserAgentPolicy::Driver,
            egress_proxy_allowed: allowed,
            icon_key: None,
            client_envelope: None,
            response_envelope: None,
            transport: None,
            error_signals: None,
            credential_schema: &[],
        }
    }

    fn cred_with_proxy(proxy: Option<&str>) -> ChannelCredential {
        ChannelCredential {
            base_url: "https://api.example.com/v1".into(),
            api_key: "sk-test".into(),
            user_agent: String::new(),
            vendor_config: match proxy {
                Some(p) => serde_json::json!({ "proxy_url": p }),
                None => serde_json::json!({}),
            },
            signing: None,
            envelope: None,
            response_envelope: None,
            proxy_url: None,
        }
    }

    #[test]
    fn allowed_and_valid_promotes() {
        let m = manifest_allowing(true);
        let mut cred = cred_with_proxy(Some("http://127.0.0.1:8080"));
        m.prepare_credential(&mut cred);
        assert_eq!(cred.proxy_url.as_deref(), Some("http://127.0.0.1:8080"));
    }

    #[test]
    fn allowed_but_invalid_stays_fail_closed() {
        let m = manifest_allowing(true);
        // OGANESSON_V1 T4.1(F2):非法代理不再被清空(那会静默回落直连)——
        // 原值保留,由 `proxy::client_for` 在出站前以 proxy_misconfigured 终止。
        let mut cred = cred_with_proxy(Some("ftp://127.0.0.1:21"));
        m.prepare_credential(&mut cred);
        assert_eq!(cred.proxy_url.as_deref(), Some("ftp://127.0.0.1:21"));
        assert!(crate::proxy::client_for(cred.proxy_url.as_deref().unwrap(), false).is_err());
    }

    #[test]
    fn disallowed_never_promotes() {
        let m = manifest_allowing(false);
        let mut cred = cred_with_proxy(Some("http://127.0.0.1:8080"));
        m.prepare_credential(&mut cred);
        assert_eq!(cred.proxy_url, None, "声明位关闭 = 恒不晋升(结构性禁代理)");
    }

    #[test]
    fn validate_proxy_url_accepts_whitelisted_schemes() {
        assert!(validate_proxy_url("http://a.example:8080").is_ok());
        assert!(validate_proxy_url("https://a.example:8443").is_ok());
        assert!(validate_proxy_url("socks5://a.example:1080").is_ok());
        // VLESS 链接:合法形状放行,坏参数显式拒绝(fail-closed)。
        assert!(validate_proxy_url(
            "vless://11111111-2222-3333-4444-555555555555@a.example:443?type=ws&security=tls&sni=a.example&path=%2Fws"
        )
        .is_ok());
        assert!(validate_proxy_url(
            "vless://11111111-2222-3333-4444-555555555555@a.example:443?security=reality"
        )
        .is_err());
        // 缺省端口(http = 80)合法
        assert!(validate_proxy_url("http://a.example").is_ok());
        // 非法
        assert!(validate_proxy_url("ftp://a.example:21").is_err());
        assert!(validate_proxy_url("not-a-url").is_err());
        assert!(validate_proxy_url("http://").is_err());
    }
}

/// UNQUADSEPTIUM_V1 B-T4:厂商自述耗尽短语声明面单测(正负控)。
#[cfg(test)]
mod error_signal_spec_tests {
    use super::*;

    #[test]
    fn from_table_defaults_to_no_exhaustion_phrases() {
        let spec = ErrorSignalSpec::from_table(&[]);
        assert!(spec.exhaustion_phrases.is_empty());
        assert!(!spec.message_exhausted("insufficient credits"));
    }

    #[test]
    fn vendor_exhaustion_phrase_hits_case_insensitively() {
        let spec = ErrorSignalSpec::from_table_with_exhaustion(&[], &["insufficient credits"]);
        assert!(spec.message_exhausted("Insufficient Credits. Add more credits and retry."));
        assert!(spec.message_exhausted("insufficient credits"));
        assert!(!spec.message_exhausted("rate limit exceeded, try again later"));
    }
}
