//! Wrapper 链语义解析：表达式 AST → 语句模型
//! （消费方判型 / 链根判型见 `consumer_kind` / `root_kind`）。
//!
//! 纯逻辑：实体信息以 `EntityIndex` 传入（外部由 project.read 构建），无 IDE 依赖。

use std::collections::HashMap;

use crate::i18n::{Lang, tr};
use crate::model::*;
use crate::names;

use super::expr::Expr;
use super::lexer::{Tok, unquote_literal};

// ---------------------------------------------------------------------------
// 输入结构
// ---------------------------------------------------------------------------

/// 实体索引：类简单名 → 表信息（外部构建）。
pub type EntityIndex = HashMap<String, TableInfo>;

/// 解析配置（表名策略 + 修饰链，来自插件设置）。
#[derive(Clone)]
pub struct ParseSettings {
    pub naming: names::TableNaming,
    pub decor: names::TableDecor,
}

impl Default for ParseSettings {
    fn default() -> Self {
        Self { naming: names::TableNaming::Snake, decor: names::TableDecor::default() }
    }
}

/// 解析产物：语句 + 元信息。
#[derive(Clone, Debug)]
pub struct WrapperPreview {
    pub statement: SqlStatement,
    /// 判型与实体解析说明（面板 meta 行）
    pub meta: String,
    /// 源链根变量名/根表达式摘要
    pub root_text: String,
    /// 语句类型（SELECT/UPDATE/DELETE）
    pub stmt_kind: &'static str,
    /// 所在顶层语句的字节区间 [start, end)（面板定位用）
    pub src_region: Option<(usize, usize)>,
    /// 索引建议上下文：列类型 + 主键（实体 @TableId 回读；静态分析证据链）
    pub advise: crate::index_advisor::AdviseCtx,
}

// ---------------------------------------------------------------------------
// 方法表
// ---------------------------------------------------------------------------

/// 条件方法（布尔重载族：`eq(condition, col, val)`）。
const CONDITION_METHODS: &[&str] = &[
    "eq", "ne", "gt", "ge", "lt", "le", "eqOrIsNull",
    "like", "notLike", "likeLeft", "likeRight", "notLikeLeft", "notLikeRight",
    "in", "notIn", "between", "notBetween", "inSql", "notInSql",
    "isNull", "isNotNull", "apply", "applyFunc", "exists", "notExists",
];

/// 链构造方法（识别链存在用）。
const WRAPPER_BUILDERS: &[&str] = &[
    // 条件
    "eq", "ne", "gt", "ge", "lt", "le", "eqOrIsNull", "eqSql", "gtSql", "geSql", "ltSql", "leSql",
    "like", "notLike", "likeLeft", "likeRight", "notLikeLeft", "notLikeRight",
    "in", "notIn", "between", "notBetween", "inSql", "notInSql",
    "isNull", "isNotNull", "apply", "applyFunc", "exists", "notExists",
    // 结构
    "select", "selectFunc", "distinct", "groupBy", "having", "orderBy", "orderByAsc", "orderByDesc",
    "last", "first", "comment",
    // 逻辑
    "or", "and", "nested", "not", "func",
    // 更新
    "set", "setSql",
];

/// 消费方方法 → 语句类型与词典 key（文案见 i18n，{0} = 方法名）。
/// 含 yjk-zhyy 平台 BaseMapperPlus 扩展（selectVo*）与 isWrapper 型 exists。
fn consumer_kind(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "selectList" | "selectMaps" | "selectVoList" => ("SELECT", "meta_consumed_list"),
        "selectOne" | "selectVoOne" => ("SELECT", "meta_consumed_one"),
        "selectCount" => ("SELECT", "meta_consumed_count"),
        "selectObjs" => ("SELECT", "meta_consumed_objs"),
        "selectPage" | "selectMapsPage" | "selectVoPage" => ("SELECT", "meta_consumed_page"),
        "exists" => ("SELECT", "meta_consumed_exists"),
        "update" => ("UPDATE", "meta_consumed_update"),
        "delete" | "remove" => ("DELETE", "meta_consumed_delete"),
        _ => return None,
    })
}

/// 链根工厂族：返回 (语句类型, 词典 key)。
fn root_factory_kind(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "lambdaQuery" | "query" => Some(("SELECT", "meta_root_factory")),
        "lambdaUpdate" => Some(("UPDATE", "meta_root_lambda_update")),
        _ => None,
    }
}

fn root_new_kind(type_name: &str) -> Option<(&'static str, String)> {
    let t = type_name.rsplit('.').next().unwrap_or(type_name);
    if t.contains("Update") {
        Some(("UPDATE", format!("new {} → UPDATE", t)))
    } else if t.contains("Query") || t.contains("Join") {
        Some(("SELECT", format!("new {} → SELECT", t)))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// 主入口
// ---------------------------------------------------------------------------

/// 解析一段 Java 源文本，返回其中全部可识别的 Wrapper 链预览。
/// 空实体索引也能解析（表名按类名推断，列集未知 → `*`）。
///
/// 同一方法内对同一变量（`lqw.eq(...)` × N）的链语句会被**合并为一个预览**；
/// `if/else` 块内的链调用转为守卫开关（动态条件）。跨方法同名变量依作用域切分。
pub fn analyze_source(src: &str, entities: &EntityIndex, settings: &ParseSettings) -> Vec<WrapperPreview> {
    analyze_source_lang(src, entities, settings, Lang::default())
}

/// 同 [`analyze_source`]，但按指定语言生成 meta/unknown 文案。
pub fn analyze_source_lang(
    src: &str,
    entities: &EntityIndex,
    settings: &ParseSettings,
    lang: Lang,
) -> Vec<WrapperPreview> {
    let stmts = super::expr::parse_java_spanned(src);
    let scope = ScopeMap::build(src);
    let mut collector = Collector { entities, settings, lang, groups: Vec::new(), previews: Vec::new() };
    for i in 0..stmts.len() {
        let (e, start) = &stmts[i];
        let end = stmts.get(i + 1).map(|(_, s)| *s).unwrap_or(src.len());
        collector.collect(e, (*start, end), scope.block_at(*start), None, false);
    }
    collector.finish()
}

/// 语句起始字节 → 所在「方法块」id（词法层花括号深度推断；0 = 类外）。
///
/// 解析器是表情级的（无方法语法树）：用 token 花括号深度近似方法作用域——
/// 深度 2（类体 { 1 → 方法体 { 2）的块即一个方法域，同域同名变量归并、
/// 异域同名变量切分，避免两个方法各自的 `lqw` 被错误合并。
struct ScopeMap {
    token_bytes: Vec<usize>,
    block: Vec<u32>,
}

impl ScopeMap {
    fn build(src: &str) -> Self {
        let toks = super::lexer::lex_spanned(src);
        let mut token_bytes = Vec::with_capacity(toks.len());
        let mut block = Vec::with_capacity(toks.len());
        let mut depth: u32 = 0;
        let mut open: Vec<u32> = Vec::new();
        let mut next: u32 = 0;
        for t in &toks {
            match &t.tok {
                Tok::Sym(s) if s == "{" => {
                    depth += 1;
                    if depth == 2 {
                        next += 1;
                        open.push(next);
                    }
                }
                Tok::Sym(s) if s == "}" => {
                    if depth == 2 {
                        open.pop();
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            token_bytes.push(t.byte);
            block.push(*open.last().unwrap_or(&0));
        }
        Self { token_bytes, block }
    }

    /// 起始字节所在方法块 id（语句起始对准某 token 字节；间隙取前一个 token 的块）。
    fn block_at(&self, byte: usize) -> u32 {
        match self.token_bytes.binary_search(&byte) {
            Ok(i) => self.block[i],
            Err(i) => {
                if i > 0 {
                    self.block[i - 1]
                } else {
                    0
                }
            }
        }
    }
}

/// if/else 守卫信息（转为动态开关）。
#[derive(Clone, Debug)]
struct GuardInfo {
    /// 守卫条件文本（else 分支为 `!(cond)` 前缀形式）
    source: String,
    /// 静态不可定值时默认渲染与否（then 分支默认开、else 分支默认关）
    default_enabled: bool,
}

impl GuardInfo {
    fn then_of(cond: &Expr) -> Self {
        Self { source: cond.source_text(), default_enabled: is_runtime_boolish(cond) }
    }
    fn else_of(cond: &Expr) -> Self {
        Self { source: format!("!({})", cond.source_text()), default_enabled: false }
    }
    fn combine(prev: Option<&GuardInfo>, cur: GuardInfo) -> GuardInfo {
        match prev {
            None => cur,
            Some(p) => GuardInfo {
                source: format!("({} && {})", p.source, cur.source),
                default_enabled: p.default_enabled && cur.default_enabled,
            },
        }
    }
}

/// 变量链条目（一条 `lqw.xxx(...)` 语句）。
struct ChainItem {
    expr: Expr,
    region: (usize, usize),
    guard: Option<GuardInfo>,
}

/// 同名同域变量链组：一个变量 → 一个合并预览。
struct VarGroup {
    var: String,
    block: u32,
    items: Vec<ChainItem>,
    /// 消费方方法名（selectList 等，判型用）
    consumer: Option<String>,
}

/// 收集器：遍历顶层语句，变量链进组、内联链直接成预览。
struct Collector<'a> {
    entities: &'a EntityIndex,
    settings: &'a ParseSettings,
    lang: Lang,
    groups: Vec<VarGroup>,
    previews: Vec<WrapperPreview>,
}

impl<'a> Collector<'a> {
    /// 递归遍历：寻找消费方调用/内联链/lambda 体/if 块中的链。
    /// `inside_consumer_arg` 防止消费方参数里的链在递归时被重复收集。
    fn collect(
        &mut self,
        e: &Expr,
        region: (usize, usize),
        block: u32,
        guard: Option<&GuardInfo>,
        inside_consumer_arg: bool,
    ) {
        // 0) if 语句：then/else 分支递归（守卫转换为动态开关）
        if let Expr::If { cond, then, otherwise } = e {
            let g_then = GuardInfo::combine(guard, GuardInfo::then_of(cond));
            for s in then {
                self.collect(s, region, block, Some(&g_then), false);
            }
            let g_else = GuardInfo::combine(guard, GuardInfo::else_of(cond));
            for s in otherwise {
                self.collect(s, region, block, Some(&g_else), false);
            }
            return;
        }
        // 1) 消费方调用：mapper.selectList(<chain>) / service.update(ent, <chain>)
        // 链定位：消费点可能在链首（`mapper.selectObjs(lqw, λ)`，链尾是后续 stream API），
        // 也可能在中段（`service.foo().selectList(w)`）。原先只看链尾名会漏判链首形态
        // （现场：selectObjs 后缀 .stream()...distinct().toList() 被误当 Wrapper 链，
        // 生成 SELECT DISTINCT * FROM ? 的垃圾预览 tab）。
        if let Expr::MethodCall { .. } = e {
            let consumer_call = chain_calls(e).into_iter().find(|c| consumer_kind(&c.name).is_some());
            if let Some(call) = consumer_call {
                // 消费方同名的条件方法区分（exists 撞名）：仅当实参含 Wrapper 信号
                //（内联链或已入组的 Wrapper 变量）才按消费方处理；
                // `lqw.exists("select 1")` 的字符串实参 → 落到分支 2 按条件方法。
                let has_chain = call.args.iter().any(|a| is_wrapper_chain(a));
                let has_var = call.args.iter().any(|a| match a {
                    Expr::Ident(v) => self.groups.iter().any(|g| &g.var == v && g.block == block),
                    _ => false,
                });
                if has_chain || has_var {
                    // 消费方实参链/裸变量入组或内联预览
                    if let Some(a) = call.args.iter().rev().find(|a| is_wrapper_chain(a)) {
                        match find_chain_root(a) {
                            Some(ChainRoot::Var(v)) => {
                                // 变量链进组，同时记录消费方
                                self.push_item(v, block, ChainItem { expr: a.clone(), region, guard: guard.cloned() }, Some(call.name.clone()));
                            }
                            _ => {
                                // 内联链（factory/new）直接成预览；守卫包裹由独立处理
                                let mut p = build_chain_preview(a, Some(&call), self.entities, self.settings, self.lang, Some(region));
                                if let (Some(p), Some(g)) = (&mut p, guard) {
                                    guard_wrap_statement(&mut p.statement, g);
                                }
                                if let Some(p) = p {
                                    self.previews.push(p);
                                }
                            }
                        }
                    } else {
                        // 消费方裸变量入参：为同名组补记消费方（判型）
                        for a in &call.args {
                            if let Expr::Ident(v) = a {
                                if let Some(g) = self.groups.iter_mut().find(|g| g.var == *v && g.block == block) {
                                    g.consumer.get_or_insert_with(|| call.name.clone());
                                }
                            }
                        }
                    }
                    // 消费方其余参数（分页对象/λ 转换等）继续深入，但跳过已处理的链本身。
                    // 消费点后的 stream 后缀（.stream()/.toList() 等无参调用）不递归：
                    // 其返回值上不会再有 Wrapper 链（冷门场景由分支 3 兜底遍历）。
                    for a in &call.args {
                        if !is_wrapper_chain(a) {
                            self.collect(a, region, block, guard, true);
                        }
                    }
                    return;
                }
                // 无 Wrapper 信号：消费方同名的条件调用（lqw.exists("…")）→ 落到分支 2
            }
        }
        // 2) 独立链语句（`lqw.eq(...)` / `new QueryWrapper<>()...`）
        if !inside_consumer_arg && is_wrapper_chain(e) {
            match find_chain_root(e) {
                Some(ChainRoot::Var(v)) => {
                    self.push_item(v, block, ChainItem { expr: e.clone(), region, guard: guard.cloned() }, None);
                }
                _ => {
                    let mut p = build_chain_preview(e, None, self.entities, self.settings, self.lang, Some(region));
                    if let (Some(p), Some(g)) = (&mut p, guard) {
                        guard_wrap_statement(&mut p.statement, g);
                    }
                    if let Some(p) = p {
                        self.previews.push(p);
                    }
                }
            }
            return;
        }
        // 3) 深入子表达式（lambda 体 / 赋值右侧 / 三元等）
        match e {
            Expr::MethodCall { receiver, args, .. } => {
                if let Some(r) = receiver {
                    self.collect(r, region, block, guard, false);
                }
                args.iter().for_each(|a| self.collect(a, region, block, guard, false));
            }
            Expr::Lambda { body, .. } | Expr::Cast(_, body) => self.collect(body, region, block, guard, false),
            Expr::LambdaBlock { stmts, .. } => {
                stmts.iter().for_each(|s| self.collect(s, region, block, guard, false))
            }
            Expr::New { args, .. } => args.iter().for_each(|a| self.collect(a, region, block, guard, false)),
            Expr::FieldAccess(r, _) => self.collect(r, region, block, guard, false),
            Expr::MethodRef(r, _) => self.collect(r, region, block, guard, false),
            Expr::Binary(l, _, r) => {
                self.collect(l, region, block, guard, false);
                self.collect(r, region, block, guard, false);
            }
            Expr::Unary(_, e) | Expr::Index(e, _) => self.collect(e, region, block, guard, false),
            Expr::Ternary(c, a, b) => {
                [c, a, b].iter().for_each(|x| self.collect(x, region, block, guard, false))
            }
            _ => {}
        }
    }

    /// 变量链条目入组：同域续组；跨方法域先结算旧组再开新组。
    fn push_item(&mut self, var: String, block: u32, item: ChainItem, consumer: Option<String>) {
        let existing = self.groups.iter().position(|g| g.var == var);
        match existing {
            Some(i) if self.groups[i].block == block => {
                if let Some(c) = consumer {
                    self.groups[i].consumer.get_or_insert(c);
                }
                if let Some(g) = self.groups.get_mut(i) {
                    g.items.push(item);
                }
            }
            Some(i) => {
                // 同名变量出现于另一方法：先结算旧组
                let old = self.groups.remove(i);
                self.previews.push(match build_group_preview(&old, self.entities, self.settings, self.lang) {
                    Some(p) => p,
                    None => return self.push_item(var, block, item, consumer),
                });
                self.push_item(var, block, item, consumer);
            }
            None => self.groups.push(VarGroup { var, block, items: vec![item], consumer }),
        }
    }

    /// 收尾：按创建顺序结算全部变量组。
    fn finish(mut self) -> Vec<WrapperPreview> {
        let groups = std::mem::take(&mut self.groups);
        for g in groups {
            if let Some(p) = build_group_preview(&g, self.entities, self.settings, self.lang) {
                self.previews.push(p);
            }
        }
        self.previews
    }
}

/// 守卫开关号（沿用语句内既有编号继续递增，避免 id 冲突）。
fn next_guard_toggle(guard: &GuardInfo, n: &mut usize) -> ConditionToggle {
    *n += 1;
    ConditionToggle { id: format!("c{}", n), source: guard.source.clone(), default_enabled: guard.default_enabled }
}

/// 给语句内无开关的条件/排序列/尾缀打守卫开关（if 包裹场景）。
fn guard_wrap_statement(statement: &mut SqlStatement, guard: &GuardInfo) {
    let mut n = crate::sqlgen::all_toggles(statement)
        .iter()
        .filter_map(|t| t.id.strip_prefix('c').and_then(|x| x.parse::<usize>().ok()))
        .max()
        .unwrap_or(0);
    let wrap_conds = |conds: &mut Vec<Condition>, n: &mut usize| {
        for c in conds.iter_mut() {
            if condition_toggle_is_none(c) {
                set_condition_toggle(c, Some(next_guard_toggle(guard, n)));
            }
        }
    };
    let wrap_groups = |groups: &mut Vec<GroupByItem>, n: &mut usize| {
        for g in groups.iter_mut() {
            if g.toggle.is_none() {
                g.toggle = Some(next_guard_toggle(guard, n));
            }
        }
    };
    let wrap_orders = |orders: &mut Vec<OrderByItem>, n: &mut usize| {
        for o in orders.iter_mut() {
            if o.toggle.is_none() {
                o.toggle = Some(next_guard_toggle(guard, n));
            }
        }
    };
    let wrap_tail = |tail: &mut Option<RawTailClause>, n: &mut usize| {
        if let Some(t) = tail {
            if t.toggle.is_none() {
                t.toggle = Some(next_guard_toggle(guard, n));
            }
        }
    };
    match statement {
        SqlStatement::Select(s) => {
            wrap_conds(&mut s.conditions, &mut n);
            wrap_groups(&mut s.group_by, &mut n);
            wrap_orders(&mut s.order_by, &mut n);
            wrap_tail(&mut s.raw_tail, &mut n);
        }
        SqlStatement::Update(s) => {
            wrap_conds(&mut s.conditions, &mut n);
            wrap_tail(&mut s.raw_tail, &mut n);
        }
        SqlStatement::Delete(s) => {
            wrap_conds(&mut s.conditions, &mut n);
            wrap_tail(&mut s.raw_tail, &mut n);
        }
    }
}

/// 条件开关位是否为空。
fn condition_toggle_is_none(c: &Condition) -> bool {
    c.toggle().is_none()
}

/// 写入条件开关位。
fn set_condition_toggle(c: &mut Condition, t: Option<ConditionToggle>) {
    let slot = match c {
        Condition::Simple { toggle, .. }
        | Condition::Like { toggle, .. }
        | Condition::InList { toggle, .. }
        | Condition::Between { toggle, .. }
        | Condition::Subquery { toggle, .. }
        | Condition::Unary { toggle, .. }
        | Condition::Raw { toggle, .. }
        | Condition::Group { toggle, .. }
        | Condition::Not { toggle, .. } => toggle,
    };
    *slot = t;
}

// ---------------------------------------------------------------------------
// 链识别
// ---------------------------------------------------------------------------

enum ChainRoot {
    /// 裸标识符变量（`wrapper.eq(...)` 的 wrapper）
    Var(String),
    /// 内联根：Wrappers.lambdaQuery() 等无 receiver 的工厂调用
    Factory(String),
    /// new 根
    New { type_name: String, type_arg: Option<String> },
}

fn find_chain_root(e: &Expr) -> Option<ChainRoot> {
    let mut cur = e;
    loop {
        match cur {
            // 任何方法调用都沿 receiver 向左追溯（链中段可能是未知/新增方法，不能因此断链）；
            // 链上是否有建造方法由 is_wrapper_chain 把关，防止任意 a.b().c() 被误认。
            Expr::MethodCall { name, receiver, .. } => match receiver {
                Some(r) => cur = r,
                None => {
                    if name.starts_with("lambda") || name == "query" {
                        return Some(ChainRoot::Factory(name.clone()));
                    }
                    return None;
                }
            },
            Expr::Ident(v) => return Some(ChainRoot::Var(v.clone())),
            Expr::New { type_name, type_arg, .. } => {
                return Some(ChainRoot::New { type_name: type_name.clone(), type_arg: type_arg.clone() })
            }
            _ => return None,
        }
    }
}

/// 链上条件方法内首个 `Xxx::getY` 的类名 → 主实体推断（变量链无泛型时的关键路径）。
fn infer_main_entity(calls: &[ChainCall]) -> Option<String> {
    for c in calls {
        for a in &c.args {
            if let Some(cls) = first_methodref_class(a) {
                return Some(cls);
            }
        }
    }
    None
}

fn first_methodref_class(e: &Expr) -> Option<String> {
    match e {
        Expr::MethodRef(r, _) => match r.as_ref() {
            Expr::Ident(s) if s.chars().next().is_some_and(|c| c.is_ascii_uppercase()) => {
                Some(s.rsplit('.').next().unwrap_or(s).to_string())
            }
            _ => None,
        },
        Expr::MethodCall { receiver, args, .. } => receiver
            .as_deref()
            .and_then(first_methodref_class)
            .or_else(|| args.iter().find_map(first_methodref_class)),
        _ => None,
    }
}

/// 链上调用（含根工厂，从左到右）。
struct ChainCall {
    name: String,
    args: Vec<Expr>,
}

/// 工厂根调用（lambdaQuery 查询/更新族）：不进方法分发也不留痕。
fn is_factory_root(call: &ChainCall) -> bool {
    call.name.starts_with("lambda") || matches!(call.name.as_str(), "query" | "update")
}

fn chain_calls(e: &Expr) -> Vec<ChainCall> {
    let mut rev = Vec::new();
    let mut cur = e;
    loop {
        match cur {
            Expr::MethodCall { name, args, .. } => {
                rev.push(ChainCall { name: name.clone(), args: args.clone() });
                match cur {
                    Expr::MethodCall { receiver: Some(r), .. } => cur = r,
                    _ => break,
                }
            }
            _ => break,
        }
    }
    rev.reverse();
    rev
}

/// 链形判断：根有效 + 链上至少一个建造方法；distinct 不单独作为链存在依据
///（与 Java Stream 的 distinct() 撞名，`list.stream().distinct().toList()` 不是 Wrapper 链；
/// 链上存在其它建造方法时 distinct 照常参与渲染，apply_call 不受限）。
/// 消费方形态（mapper.selectObjs(w).stream()...）由 collect 分支 1 抢先拦截，无需在此排除。
pub fn is_wrapper_chain(e: &Expr) -> bool {
    if find_chain_root(e).is_none() {
        return false;
    }
    chain_calls(e).iter().any(|c| c.name != "distinct" && WRAPPER_BUILDERS.contains(&c.name.as_str()))
}

fn root_text_of(e: &Expr) -> String {
    match find_chain_root(e) {
        Some(ChainRoot::Var(v)) => v,
        Some(ChainRoot::Factory(n)) => format!("{}()", n),
        Some(ChainRoot::New { type_name, type_arg }) => match type_arg {
            Some(t) => format!("new {}<{}>()", type_name, t),
            None => format!("new {}()", type_name),
        },
        None => e.source_text(),
    }
}

fn root_class_hint(e: &Expr) -> Option<String> {
    match find_chain_root(e) {
        Some(ChainRoot::New { type_arg: Some(t), .. }) => Some(t),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 构建状态
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BuilderState {
    select_cols: Vec<ColumnRef>,
    distinct: bool,
    conditions: Vec<Condition>,
    or_pending: bool,
    group_by: Vec<GroupByItem>,
    having: Option<Condition>,
    order_by: Vec<OrderByItem>,
    limit: Option<LimitClause>,
    raw_first: Option<SqlFragment>,
    raw_tail: Option<RawTailClause>,
    comment: Option<String>,
    sets: Vec<SetClause>,
    raw_set: Option<SqlFragment>,
    unknown: Vec<String>,
}

struct ChainCtx<'a> {
    entities: &'a EntityIndex,
    settings: &'a ParseSettings,
    main_entity: Option<String>,
    toggle_counter: usize,
}

impl<'a> ChainCtx<'a> {
    fn main_table(&self) -> TableInfo {
        let name = self.main_entity.as_deref().unwrap_or("?");
        if let Some(t) = self.entities.get(name) {
            return t.clone();
        }
        TableInfo {
            entity_class_name: name.to_string(),
            table_name: names::infer_table_name(name, self.settings.naming, &self.settings.decor),
            columns: vec![],
            column_types: HashMap::new(),
            primary_key: None,
        }
    }

    fn new_toggle(&mut self, source: &str, default_enabled: bool) -> ConditionToggle {
        self.toggle_counter += 1;
        ConditionToggle { id: format!("c{}", self.toggle_counter), source: source.to_string(), default_enabled }
    }
}

// ---------------------------------------------------------------------------
// 链 → 语句模型
// ---------------------------------------------------------------------------

fn build_chain_preview(
    chain: &Expr,
    consumer: Option<&ChainCall>,
    entities: &EntityIndex,
    settings: &ParseSettings,
    lang: Lang,
    region: Option<(usize, usize)>,
) -> Option<WrapperPreview> {
    let mut kind: Option<&'static str> = None;
    let mut meta_parts: Vec<String> = Vec::new();

    // 消费方判型（最高优先）
    if let Some(call) = consumer {
        if let Some((k, why)) = consumer_kind(&call.name) {
            kind = Some(k);
            meta_parts.push(tr(lang, why, &[call.name.as_str()]));
        }
    }

    let calls = chain_calls(chain);
    let root_txt = root_text_of(chain);

    // 根判型
    if kind.is_none() {
        if let Some(ChainRoot::Factory(n)) = find_chain_root(chain) {
            if let Some((k, note)) = root_factory_kind(&n) {
                kind = Some(k);
                meta_parts.push(tr(lang, note, &[n.as_str()]));
            }
        } else if let Some(ChainRoot::New { type_name, .. }) = find_chain_root(chain) {
            if let Some((k, note)) = root_new_kind(type_name.as_str()) {
                kind = Some(k);
                meta_parts.push(note);
            }
        }
    }

    // set/setSql 存在 → UPDATE
    if kind.is_none() && calls.iter().any(|c| matches!(c.name.as_str(), "set" | "setSql")) {
        kind = Some("UPDATE");
        meta_parts.push(tr(lang, "meta_set_update", &[]));
    }
    let stmt_kind = kind.unwrap_or("SELECT");
    if kind.is_none() {
        meta_parts.push(tr(lang, "meta_default_select", &[]));
    }

    let main_entity = root_class_hint(chain)
        .or_else(|| consumer_entity_arg(consumer))
        .or_else(|| infer_main_entity(&calls));
    let mut ctx = ChainCtx { entities, settings, main_entity: main_entity.clone(), toggle_counter: 0 };
    if let Some(m) = &main_entity {
        meta_parts.push(if ctx.entities.contains_key(m) {
            tr(lang, "meta_entity_resolved", &[m])
        } else {
            tr(lang, "meta_entity_unreadable", &[m])
        });
    }

    let mut st = BuilderState::default();
    for call in &calls {
        if WRAPPER_BUILDERS.contains(&call.name.as_str()) {
            apply_call(call, &mut ctx, &mut st);
        } else if !is_factory_root(call) {
            // 未识别方法留痕（带实参摘要，不静默丢）
            st.unknown.push(call_label(call));
        }
    }

    // 消费方附加（selectCount → COUNT(*)）
    if let Some(call) = consumer {
        if call.name == "selectCount" {
            st.select_cols.push(ColumnRef { column_name: "*".into(), function: Some("COUNT".into()), ..Default::default() });
        }
    }

    let table = ctx.main_table();
    let statement = finish_statement(stmt_kind, st, table);

        Some(WrapperPreview {
        advise: crate::index_advisor::AdviseCtx::from_parts(
            statement.table().column_types.clone(),
            statement.table().primary_key.clone(),
        ),
            statement,
        meta: meta_parts.join(if lang == Lang::Zh { "；" } else { "; " }),
            root_text: root_txt,
            stmt_kind,
            src_region: region,
        })
}

/// 变量组 → 合并预览：同一方法内同变量全部链语句依源码顺序汇成单条语句模型。
/// if/else 守卫转为动态开关；无开关槽位的守卫调用（first / last-LIMIT）留痕跳过。
/// groupBy 自 0.3.2 起有开关槽位（关闭 = 不渲染 GROUP BY），不再跳过。
fn build_group_preview(
    g: &VarGroup,
    entities: &EntityIndex,
    settings: &ParseSettings,
    lang: Lang,
) -> Option<WrapperPreview> {
    let mut kind: Option<&'static str> = None;
    let mut meta_parts: Vec<String> = Vec::new();

    if let Some(cname) = &g.consumer {
        if let Some((k, why)) = consumer_kind(cname) {
            kind = Some(k);
            meta_parts.push(tr(lang, why, &[cname.as_str()]));
        }
    }

    let all_calls: Vec<ChainCall> = g.items.iter().flat_map(|it| chain_calls(&it.expr)).collect();
    if kind.is_none() && all_calls.iter().any(|c| matches!(c.name.as_str(), "set" | "setSql")) {
        kind = Some("UPDATE");
        meta_parts.push(tr(lang, "meta_set_update", &[]));
    }
    let stmt_kind = kind.unwrap_or("SELECT");
    let n_stmts = g.items.len();
    meta_parts.push(if kind.is_none() {
        tr(lang, "meta_merge_default", &[&n_stmts.to_string()])
    } else {
        tr(lang, "meta_merge", &[&n_stmts.to_string()])
    });

    let main_entity = infer_main_entity(&all_calls);
    let mut ctx = ChainCtx { entities, settings, main_entity: main_entity.clone(), toggle_counter: 0 };
    if let Some(m) = &main_entity {
        meta_parts.push(if ctx.entities.contains_key(m) {
            tr(lang, "meta_entity_resolved", &[m])
        } else {
            tr(lang, "meta_entity_unreadable", &[m])
        });
    }

    let mut st = BuilderState::default();
    let mut guarded_count = 0usize;
    for item in &g.items {
        let calls = chain_calls(&item.expr);
        for call in &calls {
            if !WRAPPER_BUILDERS.contains(&call.name.as_str()) {
                if !is_factory_root(call) {
                    st.unknown.push(call_label(call));
                }
                continue;
            }
            let guard = item.guard.as_ref();
            if guard.is_some() {
                guarded_count += 1;
            }
            // 守卫下无开关槽位的调用：留痕跳过（first；last 的 LIMIT 形态）。
            // groupBy 不在此列：其开关关闭 = 不渲染 GROUP BY 子句（SQL 仍合法）。
            if guard.is_some() {
                let untogglable = call.name == "first"
                    || (call.name == "last"
                        && call
                            .args
                            .first()
                            .and_then(fragment_text)
                            .map(|t| t.trim().trim_end_matches(';').to_ascii_lowercase().starts_with("limit"))
                            .unwrap_or(false));
                if untogglable {
                    st.unknown.push(tr(lang, "meta_guard_untoggled", &[&call_label(call)]));
                    continue;
                }
            }
            let cond_before = st.conditions.len();
            let ob_before = st.order_by.len();
            let gb_before = st.group_by.len();
            let tail_before = st.raw_tail.is_some();
            apply_call(call, &mut ctx, &mut st);
            if let Some(gd) = guard {
                for c in st.conditions.iter_mut().skip(cond_before) {
                    if condition_toggle_is_none(c) {
                        let t = ctx.new_toggle(&gd.source, gd.default_enabled);
                        set_condition_toggle(c, Some(t));
                    }
                }
                for g2 in st.group_by.iter_mut().skip(gb_before) {
                    if g2.toggle.is_none() {
                        g2.toggle = Some(ctx.new_toggle(&gd.source, gd.default_enabled));
                    }
                }
                for o in st.order_by.iter_mut().skip(ob_before) {
                    if o.toggle.is_none() {
                        o.toggle = Some(ctx.new_toggle(&gd.source, gd.default_enabled));
                    }
                }
                if let Some(t) = st.raw_tail.as_mut() {
                    if call.name == "last" && (!tail_before || t.toggle.is_none()) {
                        t.toggle = Some(ctx.new_toggle(&gd.source, gd.default_enabled));
                    }
                }
            }
        }
    }

    if g.consumer.as_deref() == Some("selectCount") {
        st.select_cols.push(ColumnRef { column_name: "*".into(), function: Some("COUNT".into()), ..Default::default() });
    }
    if guarded_count > 0 {
        meta_parts.push(tr(lang, "meta_guards_to_toggles", &[&guarded_count.to_string()]));
    }

    let table = ctx.main_table();
    let region = g
        .items
        .iter()
        .map(|it| it.region)
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
        .map(|(s, e)| (s, e));

    let statement = finish_statement(stmt_kind, st, table);

    Some(WrapperPreview {
        advise: crate::index_advisor::AdviseCtx::from_parts(
            statement.table().column_types.clone(),
            statement.table().primary_key.clone(),
        ),
        statement,
        meta: meta_parts.join(if lang == Lang::Zh { "；" } else { "; " }),
        root_text: g.var.clone(),
        stmt_kind,
        src_region: region,
    })
}

/// 建造状态 → 语句模型（单链与合并组共用）。
fn finish_statement(stmt_kind: &str, st: BuilderState, table: TableInfo) -> SqlStatement {    match stmt_kind {
        "UPDATE" => SqlStatement::Update(UpdateStatement {
            table,
            table_alias: None,
            sets: st.sets,
            raw_set: st.raw_set,
            conditions: st.conditions,
            joins: vec![],
            limit: st.limit,
            raw_tail: st.raw_tail,
            unknown_methods: st.unknown,
        }),
        "DELETE" => SqlStatement::Delete(DeleteStatement {
            table,
            conditions: st.conditions,
            limit: st.limit,
            unknown_methods: st.unknown,
            ..Default::default()
        }),
        _ => SqlStatement::Select(SelectStatement {
            table,
            table_alias: None,
            select_columns: st.select_cols,
            distinct: st.distinct,
            conditions: st.conditions,
            joins: vec![],
            group_by: st.group_by,
            having: st.having,
            order_by: st.order_by,
            limit: st.limit,
            raw_first: st.raw_first,
            raw_tail: st.raw_tail,
            comment: st.comment,
            unknown_methods: st.unknown,
        }),
    }
}

// ---------------------------------------------------------------------------
// 单调用分发（主链与嵌套 lambda 共用）
// ---------------------------------------------------------------------------

fn apply_call(call: &ChainCall, ctx: &mut ChainCtx, st: &mut BuilderState) {
    let label = call_label(call);
    let (flag, rest) = strip_flag(call);
    let toggle = |ctx: &mut ChainCtx| flag.map(|(s, v)| ctx.new_toggle(&s, v));

    match call.name.as_str() {
        // ---------- SELECT 列 ----------
        "select" => {
            for a in &call.args {
                match a {
                    Expr::MethodRef(..) => {
                        if let Some(c) = col_of_expr(a, ctx) {
                            st.select_cols.push(c);
                        } else {
                            st.unknown.push(label.clone());
                        }
                    }
                    Expr::Literal(_) => {
                        if let Some(text) = fragment_text(a) {
                            for part in text.split(',') {
                                let p = part.trim();
                                if !p.is_empty() {
                                    st.select_cols.push(parse_maybe_qualified_column(p));
                                }
                            }
                        }
                    }
                    _ => st.unknown.push(label.clone()),
                }
            }
        }
        "distinct" => st.distinct = true,

        // ---------- 比较 ----------
        "eq" | "ne" | "gt" | "ge" | "lt" | "le" => {
            let t = toggle(ctx);
            let (c, v) = two_col_value(&rest, ctx);
            match (c, v) {
                (Some(c), Some(v)) => push_condition(&mut st.conditions, cond_simple(c, eq_op(&call.name), v, t), &mut st.or_pending),
                _ => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }
        "eqOrIsNull" => {
            let t = toggle(ctx);
            let (c, v) = two_col_value(&rest, ctx);
            match (c, v) {
                (Some(c), Some(SqlValue::Literal { raw, .. })) if raw == "null" => {
                    push_condition(&mut st.conditions, Condition::Unary { column: c, op: "IS NULL".into(), toggle: t }, &mut st.or_pending)
                }
                (Some(c), Some(v)) => push_condition(&mut st.conditions, cond_simple(c, "=", v, t), &mut st.or_pending),
                _ => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }

        // ---------- 模糊 ----------
        "like" | "notLike" | "likeLeft" | "likeRight" | "notLikeLeft" | "notLikeRight" => {
            let t = toggle(ctx);
            let (negated, pos) = like_shape(&call.name);
            let (c, v) = two_col_value(&rest, ctx);
            match (c, v) {
                (Some(c), Some(v)) => push_condition(
                    &mut st.conditions,
                    Condition::Like { column: c, negated, position: pos, value: v, toggle: t },
                    &mut st.or_pending,
                ),
                _ => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }

        // ---------- 集合 / 范围 ----------
        "in" | "notIn" => {
            let t = toggle(ctx);
            let negated = call.name == "notIn";
            let c = rest.first().and_then(|a| col_of_expr(a, ctx));
            let vs: Vec<SqlValue> = rest.iter().skip(1).flat_map(value_args).collect();
            if c.is_none() {
                if rest.len() == 1 {
                    return; // in(col, emptyColl) 合法空语义
                }
                drop_condition(&mut st.unknown, &label, &mut st.or_pending);
                return;
            }
            if vs.is_empty() {
                if rest.len() > 1 {
                    return; // in(col, coll) 集合静态不可知 → 空集合不产出，跳过并不留痕（集合非空不可证）
                }
                return;
            }
            push_condition(&mut st.conditions, Condition::InList { column: c.unwrap(), negated, values: vs, toggle: t }, &mut st.or_pending);
        }
        "between" | "notBetween" => {
            let t = toggle(ctx);
            let negated = call.name == "notBetween";
            let c = rest.first().and_then(|a| col_of_expr(a, ctx));
            let lo = rest.get(1).and_then(|a| value_of(a));
            let hi = rest.get(2).and_then(|a| value_of(a));
            match (c, lo, hi) {
                (Some(c), Some(lo), Some(hi)) => push_condition(
                    &mut st.conditions,
                    Condition::Between { column: c, negated, from: lo, to: hi, toggle: t },
                    &mut st.or_pending,
                ),
                _ => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }
        "inSql" | "notInSql" => {
            let t = toggle(ctx);
            let negated = call.name == "notInSql";
            let c = rest.first().and_then(|a| col_of_expr(a, ctx));
            let f = rest.get(1).and_then(fragment_of);
            match (c, f) {
                (Some(c), Some(f)) => push_condition(
                    &mut st.conditions,
                    Condition::Subquery { column: Some(c), op: "IN".into(), fragment: f, negated, toggle: t },
                    &mut st.or_pending,
                ),
                _ => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }
        "isNull" | "isNotNull" => {
            let t = toggle(ctx);
            let op = if call.name == "isNull" { "IS NULL" } else { "IS NOT NULL" };
            match rest.first().and_then(|a| col_of_expr(a, ctx)) {
                Some(c) => push_condition(&mut st.conditions, Condition::Unary { column: c, op: op.into(), toggle: t }, &mut st.or_pending),
                None => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }

        // ---------- 片段 / 子查询 ----------
        "apply" | "applyFunc" => {
            let t = toggle(ctx);
            match parse_apply_template(&rest) {
                Some((text, params)) if !text.trim().is_empty() => push_condition(
                    &mut st.conditions,
                    Condition::Raw { text, params, toggle: t },
                    &mut st.or_pending,
                ),
                Some(_) => {} // apply("") 合法空语义
                None => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }
        "exists" | "notExists" => {
            let t = toggle(ctx);
            let negated = call.name == "notExists";
            match rest.first().and_then(fragment_of) {
                Some(f) => push_condition(
                    &mut st.conditions,
                    Condition::Subquery { column: None, op: "EXISTS".into(), fragment: f, negated, toggle: t },
                    &mut st.or_pending,
                ),
                None => drop_condition(&mut st.unknown, &label, &mut st.or_pending),
            }
        }

        // ---------- 结构 ----------
        "groupBy" => {
            let mut got = 0;
            for a in &call.args {
                if let Some(c) = col_of_expr(a, ctx) {
                    st.group_by.push(GroupByItem { column: c, toggle: None });
                    got += 1;
                }
            }
            if got == 0 && !call.args.is_empty() {
                st.unknown.push(label.clone());
            }
        }
        "having" => match parse_apply_template(&rest) {
            Some((text, params)) if !text.trim().is_empty() => {
                st.having = Some(Condition::Raw { text, params, toggle: None });
            }
            _ => st.unknown.push(label.clone()),
        },
        "orderByAsc" | "orderByDesc" => {
            let asc = call.name == "orderByAsc";
            let mut got = 0;
            for a in &rest {
                if let Some(c) = col_of_expr(a, ctx) {
                    st.order_by.push(OrderByItem { column: c, asc, toggle: None });
                    got += 1;
                }
            }
            if got == 0 && call.args.is_empty() {
                st.unknown.push(label.clone());
            }
        }
        "orderBy" => {
            let mut rest2 = rest;
            let asc = rest2.first().and_then(boolean_arg_of).unwrap_or(true);
            if rest2.first().and_then(boolean_arg_of).is_some() {
                rest2.remove(0);
            }
            let mut got = 0;
            for a in &rest2 {
                if let Some(c) = col_of_expr(a, ctx) {
                    st.order_by.push(OrderByItem { column: c, asc, toggle: None });
                    got += 1;
                }
            }
            if got == 0 {
                st.unknown.push(label.clone());
            }
        }
        "last" => {
            let Some(text) = rest.first().and_then(fragment_text).or_else(|| rest.first().and_then(|e| e.literal_str().map(|s| s.to_string()))) else {
                return;
            };
            let t = text.trim().trim_end_matches(';').to_string();
            let lower = t.to_ascii_lowercase();
            if lower.starts_with("limit") {
                if let Some(l) = parse_limit_tail(&lower) {
                    st.limit = Some(l);
                    return;
                }
            }
            // 非 LIMIT 尾缀：覆盖语义取最后一条（多条 last 只有最后生效，遍历自然覆盖）
            st.raw_tail = Some(RawTailClause::plain(SqlFragment { text: t.clone(), params: unknown_params_for(&t) }));
        }
        "first" => {
            match rest.first().and_then(fragment_text) {
                Some(t) => st.raw_first = Some(SqlFragment { text: t, params: vec![] }),
                None => st.unknown.push(label.clone()),
            }
        }
        "comment" => {
            if let Some(t) = rest.first().and_then(|e| e.literal_str()) {
                st.comment = Some(t.to_string());
            }
        }

        // ---------- 逻辑分组 ----------
        "or" => {
            if rest.is_empty() {
                st.or_pending = true;
            } else if let Some(mut group) = nested_group(&rest, ctx) {
                // or(consumer)：外层 OR + 组内恒 AND
                // 布尔重载 or(condition, consumer)：组级开关（无则恒真）
                let t = toggle(ctx);
                if t.is_some() && condition_toggle_is_none(&group) {
                    set_condition_toggle(&mut group, t);
                }
                push_condition(&mut st.conditions, group, &mut st.or_pending);
                st.or_pending = true;
            }
        }
        "and" | "nested" | "func" => {
            if let Some(mut group) = nested_group(&rest, ctx) {
                // 布尔重载 and(condition, consumer)：组级开关
                let t = toggle(ctx);
                if t.is_some() && condition_toggle_is_none(&group) {
                    set_condition_toggle(&mut group, t);
                }
                push_condition(&mut st.conditions, group, &mut st.or_pending);
            }
        }
        "not" => {
            if let Some(group) = nested_group(&rest, ctx) {
                push_condition(
                    &mut st.conditions,
                    Condition::Not { child: group.into(), toggle: None },
                    &mut st.or_pending,
                );
            }
        }

        // ---------- 更新 ----------
        "set" => {
            let (c, v) = two_col_value(&rest, ctx);
            match (c, v) {
                (Some(c), Some(v)) => st.sets.push(SetClause { column: c, value: v }),
                _ => st.unknown.push(label.clone()),
            }
        }
        "setSql" => match rest.first().and_then(fragment_of) {
            Some(f) => st.raw_set = Some(f),
            None => st.unknown.push(label.clone()),
        },

        // 工厂根调用本身：跳过（判型阶段已处理）
        _ => {}
    }
}

/// 嵌套 lambda 组：收集体内条件成 Group。
fn nested_group(args: &[Expr], ctx: &mut ChainCtx) -> Option<Condition> {
    for a in args {
        let stmts: Vec<Expr> = match a {
            Expr::Lambda { body, .. } => vec![(**body).clone()],
            Expr::LambdaBlock { stmts, .. } => stmts.clone(),
            _ => continue,
        };
        let mut inner = BuilderState::default();
        for s in &stmts {
            for call in chain_calls(s) {
                if WRAPPER_BUILDERS.contains(&call.name.as_str()) {
                    apply_call(&call, ctx, &mut inner);
                }
            }
        }
        if inner.conditions.is_empty() {
            continue;
        }
        // 单条件不额外包组（避免 `(a OR b)` 变 `((a OR b))` 双层括号）
        if inner.conditions.len() == 1 {
            return inner.conditions.pop();
        }
        return Some(Condition::Group { connector: Connector::And, children: inner.conditions, toggle: None });
    }
    None
}

// ---------------------------------------------------------------------------
// 参数辅助
// ---------------------------------------------------------------------------

fn eq_op(name: &str) -> &'static str {
    match name {
        "eq" => "=",
        "ne" => "<>",
        "gt" => ">",
        "ge" => ">=",
        "lt" => "<",
        _ => "<=",
    }
}

fn like_shape(name: &str) -> (bool, LikePosition) {
    match name {
        "like" => (false, LikePosition::Both),
        "notLike" => (true, LikePosition::Both),
        "likeLeft" => (false, LikePosition::Left),
        "likeRight" => (false, LikePosition::Right),
        "notLikeLeft" => (true, LikePosition::Left),
        _ => (true, LikePosition::Right),
    }
}

fn cond_simple(column: ColumnRef, op: &str, value: SqlValue, toggle: Option<ConditionToggle>) -> Condition {
    Condition::Simple { column, op: op.into(), value, toggle }
}

fn call_label(call: &ChainCall) -> String {
    let args: Vec<String> = call.args.iter().map(|a| a.source_text()).collect();
    format!("{}({})", call.name, args.join(", "))
}

/// 布尔前缀剥离：条件方法首参 true/false 字面量或运行期布尔。
fn strip_flag(call: &ChainCall) -> (Option<(String, bool)>, Vec<Expr>) {
    let is_conditional = CONDITION_METHODS.contains(&call.name.as_str())
        || matches!(call.name.as_str(), "and" | "or" | "nested" | "not" | "func" | "orderBy" | "having" | "set");
    if !is_conditional || call.args.is_empty() {
        return (None, call.args.clone());
    }
    let mut rest = call.args.clone();
    let first_is_bool = matches!(rest.first(), Some(Expr::Literal(f)) if f.as_str() == "true" || f.as_str() == "false");
    if first_is_bool {
        let f = match rest.first() {
            Some(Expr::Literal(f)) => f.clone(),
            _ => unreachable!(),
        };
        let v = f == "true";
        rest.remove(0);
        if !rest.is_empty() {
            return (Some((f, v)), rest);
        }
        return (None, call.args.clone());
    }
    // 运行期布尔启发：3 参的二元条件方法
    let is_col_value_method = matches!(
        call.name.as_str(),
        "eq" | "ne" | "gt" | "ge" | "lt" | "le" | "like" | "notLike" | "likeLeft" | "likeRight"
            | "notLikeLeft" | "notLikeRight" | "eqOrIsNull"
    );
    if is_col_value_method && rest.len() == 3 && is_runtime_boolish(&rest[0]) {
        let src = rest.remove(0).source_text();
        return (Some((src, true)), rest); // 无法定值 → 默认渲染（宁可多渲染不静默丢）
    }
    // 运行期布尔启发：集合 / 范围方法的布尔重载
    // （in/notIn(cond, col, coll) 3 参；between/notBetween(cond, col, lo, hi) 4 参。
    //   首参为 CollUtil.isNotEmpty 等判空/判等调用时视为条件开关，否则首参会被
    //   误当列引用导致整条 in/between 丢弃进 unknown。）
    let coll_arity = match call.name.as_str() {
        "in" | "notIn" => 3,
        "between" | "notBetween" => 4,
        _ => 0,
    };
    if coll_arity > 0 && rest.len() == coll_arity && is_runtime_boolish(&rest[0]) {
        let src = rest.remove(0).source_text();
        return (Some((src, true)), rest); // 同上：默认渲染 + 开关可勾选
    }
    // 运行期布尔启发：逻辑组方法（and/or(cond, consumer)）
    let is_group_method = matches!(call.name.as_str(), "and" | "or" | "nested" | "func");
    if is_group_method && rest.len() >= 2 && is_runtime_boolish(&rest[0]) {
        let src = rest.remove(0).source_text();
        return (Some((src, true)), rest); // 同上：默认渲染
    }
    (None, call.args.clone())
}

fn is_runtime_boolish(e: &Expr) -> bool {
    match e {
        Expr::MethodCall { name, .. } => {
            name.starts_with("is") || matches!(name.as_str(), "contains" | "equals" | "isEmpty" | "isNotEmpty" | "nonNull")
        }
        Expr::Binary(_, op, _) => matches!(op.as_str(), "==" | "!=" | ">" | "<" | ">=" | "<=" | "&&" | "||"),
        Expr::Unary(op, _) if op == "!" => true,
        Expr::Ternary(..) => true, // `flag ? x : y` 产生运行期值，布尔形态按标志处理
        Expr::Ident(v) => {
            v.starts_with("flag") || v.starts_with("is") || v.starts_with("enable") || v.starts_with("condition")
        }
        Expr::FieldAccess(_, f) => {
            f.starts_with("flag") || f.starts_with("is") || f.starts_with("enable") || f.starts_with("condition")
        }
        _ => false,
    }
}

/// 表达式 → 列引用：lambda 引用或字符串列名。
fn col_of_expr(e: &Expr, ctx: &mut ChainCtx) -> Option<ColumnRef> {
    match e {
        Expr::MethodRef(class, getter) => {
            let cls = match class.as_ref() {
                Expr::Ident(s) => s.rsplit('.').next().unwrap_or(s).to_string(),
                _ => return None,
            };
            if !cls.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                return None; // 变量::get 形态不可靠
            }
            let prop = names::getter_to_property(getter);
            if prop == getter {
                return None; // 非 getter 形态
            }
            if let Some(t) = ctx.entities.get(&cls) {
                let snake = names::property_to_column(prop);
                if let Some(found) = t.columns.iter().find(|c| c.eq_ignore_ascii_case(&snake)) {
                    return Some(ColumnRef { column_name: found.clone(), ..Default::default() });
                }
            }
            Some(ColumnRef { column_name: names::property_to_column(prop), ..Default::default() })
        }
        Expr::Literal(raw) if raw.starts_with('"') || raw.starts_with('\'') => {
            let s = unquote_literal(raw);
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            if t.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                return Some(parse_maybe_qualified_column(t));
            }
            None
        }
        _ => None,
    }
}

/// `"t.name"` / `"name"` → ColumnRef。
pub fn parse_maybe_qualified_column(text: &str) -> ColumnRef {
    let t = text.trim();
    match t.split_once('.') {
        Some((alias, col)) => ColumnRef {
            table_alias: Some(alias.trim().to_string()),
            column_name: col.trim().to_string(),
            ..Default::default()
        },
        None => ColumnRef { column_name: t.to_string(), ..Default::default() },
    }
}

/// 表达式 → 值：字面量直转；变量/调用 → 占位（来源=原文摘要）。
fn value_of(e: &Expr) -> Option<SqlValue> {
    match e {
        Expr::Literal(raw) => {
            if raw.starts_with('"') || raw.starts_with('\'') {
                Some(SqlValue::Literal { raw: raw.clone(), unquoted: unquote_literal(raw), ty: "String".into() })
            } else if raw == "true" || raw == "false" {
                Some(SqlValue::Literal { raw: raw.clone(), unquoted: String::new(), ty: "Boolean".into() })
            } else if raw == "null" {
                Some(SqlValue::Literal { raw: raw.clone(), unquoted: String::new(), ty: "Null".into() })
            } else {
                Some(SqlValue::Literal { raw: raw.clone(), unquoted: String::new(), ty: "Number".into() })
            }
        }
        Expr::Ident(_) | Expr::FieldAccess(..) | Expr::MethodCall { .. } | Expr::MethodRef(..)
        | Expr::Cast(..) | Expr::Index(..) | Expr::New { .. } | Expr::Unary(..) | Expr::Binary(..)
        | Expr::Ternary(..) => Some(SqlValue::placeholder(&e.source_text())),
        _ => None,
    }
}

/// 表达式集合 → 值列表：`Arrays.asList(1, 2)` / `List.of(...)` / `Collections.singletonList(x)` 展开；单值直转。
fn value_args(e: &Expr) -> Vec<SqlValue> {
    match e {
        Expr::MethodCall { name, args, .. }
            if matches!(name.as_str(), "asList" | "of" | "singletonList" | "copyOf" | "unmodifiableList") && !args.is_empty() =>
        {
            args.iter().filter_map(value_of).collect()
        }
        _ => value_of(e).map(|v| vec![v]).unwrap_or_default(),
    }
}

/// 表达式 → SQL 片段（字符串字面量 / 字符串拼接）。
fn fragment_of(e: &Expr) -> Option<SqlFragment> {
    match e {
        Expr::Literal(raw) if raw.starts_with('"') => {
            let text = unquote_literal(raw);
            let params = unknown_params_for(&text);
            Some(SqlFragment { text, params })
        }
        Expr::Binary(l, op, r) if op == "+" => {
            let mut text = String::new();
            let mut params = Vec::new();
            if fold_concat(l, &mut text, &mut params) && fold_concat(r, &mut text, &mut params) {
                Some(SqlFragment { text, params })
            } else {
                None
            }
        }
        _ => None,
    }
}

fn fold_concat(e: &Expr, text: &mut String, params: &mut Vec<String>) -> bool {
    match e {
        Expr::Literal(raw) if raw.starts_with('"') => {
            text.push_str(&unquote_literal(raw));
            true
        }
        Expr::Binary(l, op, r) if op == "+" => fold_concat(l, text, params) && fold_concat(r, text, params),
        _ => {
            text.push('?');
            params.push(e.source_text());
            true
        }
    }
}

fn fragment_text(e: &Expr) -> Option<String> {
    match e {
        Expr::Literal(raw) if raw.starts_with('"') => Some(unquote_literal(raw)),
        _ => None,
    }
}

fn boolean_arg_of(e: &Expr) -> Option<bool> {
    match e {
        Expr::Literal(s) if s == "true" => Some(true),
        Expr::Literal(s) if s == "false" => Some(false),
        _ => None,
    }
}

/// apply/having 模板：静态文本 + `{i}` → `?` 绑定参数来源。
fn parse_apply_template(args: &[Expr]) -> Option<(String, Vec<SqlValue>)> {
    let first = args.first()?;
    let tmpl_raw = match first {
        Expr::Literal(raw) if raw.starts_with('"') || raw.starts_with('\'') => unquote_literal(raw),
        Expr::Binary(..) => fragment_of(first)?.text,
        _ => return None,
    };
    let mut text = String::with_capacity(tmpl_raw.len());
    let mut params = Vec::new();
    let chars: Vec<char> = tmpl_raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            let mut j = i + 1;
            let mut num = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                num.push(chars[j]);
                j += 1;
            }
            if j < chars.len() && chars[j] == '}' && !num.is_empty() {
                let idx: usize = num.parse().unwrap_or(0);
                let src = args
                    .get(1 + idx)
                    .map(|e| e.source_text())
                    .unwrap_or_else(|| UNKNOWN_PARAM.to_string());
                text.push('?');
                params.push(SqlValue::placeholder(&src));
                i = j + 1;
                continue;
            }
            if j < chars.len() && chars[j] == '}' {
                i = j + 1;
                continue;
            }
        }
        text.push(chars[i]);
        i += 1;
    }
    // 模板内自写 `?`（无 {i}）：按序占用 rest 实参，不足则 UNKNOWN
    if params.is_empty() {
        let qs = tmpl_raw.matches('?').count();
        for q in 0..qs {
            let src = args.get(1 + q).map(|e| e.source_text());
            match src {
                Some(s) => params.push(SqlValue::placeholder(&s)),
                None => params.push(SqlValue::fragment_placeholder()),
            }
        }
    }
    Some((text, params))
}

fn unknown_params_for(text: &str) -> Vec<String> {
    let n = text.matches('?').count();
    vec![UNKNOWN_PARAM.to_string(); n]
}

/// `limit 10` / `limit 1, 10` 解析。
fn parse_limit_tail(lower_trimmed: &str) -> Option<LimitClause> {
    let rest = lower_trimmed.strip_prefix("limit")?.trim().trim_end_matches(';');
    if let Some((a, b)) = rest.split_once(',') {
        let (off, cnt) = (a.trim(), b.trim());
        if ok_num(off) && ok_num(cnt) {
            return Some(LimitClause { offset: Some(SqlValue::number_literal(off)), count: SqlValue::number_literal(cnt) });
        }
        return None;
    }
    if ok_num(rest) {
        return Some(LimitClause { offset: None, count: SqlValue::number_literal(rest) });
    }
    None
}

fn ok_num(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// (col, value) 双参提取。
fn two_col_value(args: &[Expr], ctx: &mut ChainCtx) -> (Option<ColumnRef>, Option<SqlValue>) {
    let col = args.first().and_then(|a| col_of_expr(a, ctx));
    let val = args.get(1).and_then(value_of);
    (col, val)
}

/// orPending 时与前一条件组成 OR 组；失败同样复位。
fn push_condition(conditions: &mut Vec<Condition>, cond: Condition, or_pending: &mut bool) {
    if *or_pending && !conditions.is_empty() {
        let prev = conditions.pop().unwrap();
        conditions.push(Condition::Group { connector: Connector::Or, children: vec![prev, cond], toggle: None });
    } else {
        conditions.push(cond);
    }
    *or_pending = false;
}

/// 条件解析失败：留痕 + or_pending 复位（OR 已被消耗）。
fn drop_condition(unknown: &mut Vec<String>, label: &str, or_pending: &mut bool) {
    unknown.push(label.to_string());
    *or_pending = false;
}

/// 消费方首个非 wrapper 参数若为 `new User()` → 主实体类提示。
fn consumer_entity_arg(consumer: Option<&ChainCall>) -> Option<String> {
    let call = consumer?;
    if call.name == "update" {
        if let Some(Expr::New { type_name, .. }) = call.args.first() {
            return Some(type_name.rsplit('.').next().unwrap_or(type_name).to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlgen::{generate, RenderOptions};

    fn parse_one(src: &str) -> WrapperPreview {
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "expect 1 chain, got {}: {:?}", out.len(), out.iter().map(|p| p.stmt_kind).collect::<Vec<_>>());
        out.into_iter().next().unwrap()
    }

    fn sql(p: &WrapperPreview) -> String {
        generate(&p.statement, &RenderOptions::default()).sql
    }

    #[test]
    fn duplicate_root_var_merges_into_one_chain() {
        // 同方法内同名变量：合并为一个预览，两条件都进 WHERE
        let src = "lqw.eq(User::getName, \"a\");\nfoo();\nlqw.eq(User::getAge, 1);";
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "同变量合并为单预览: {out:?}");
        let s = sql(&out[0]);
        assert!(s.contains("name = 'a'"), "{s}");
        assert!(s.contains("age = 1"), "{s}");
        let r = out[0].src_region.expect("region");
        assert!(r.0 < r.1, "region 有效: {r:?}");
        // region 覆盖首条与末条链语句
        assert!(src[r.0..r.1].contains("getName"), "region 起于首条: {r:?}");
        assert!(src[..r.1].contains("getAge"), "region 终点覆盖末条链: {r:?}");
    }

    #[test]
    fn if_guard_becomes_dynamic_toggle() {
        let src = "lqw.eq(User::getName, \"a\");\nif (bo.getHospitalId() != null) {\n    lqw.apply(\"find_in_set(hospital_id, ?)\", bo.getHospitalId());\n}";
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1);
        let p = &out[0];
        let toggles = crate::sqlgen::all_toggles(&p.statement);
        // eq 无布尔重载无守卫 → 恒渲染；apply 在 if 内 → 守卫开关（运行期默认开）
        assert_eq!(toggles.len(), 1, "toggles: {toggles:?}");
        assert!(toggles[0].source.contains("!="), "守卫来源: {}", toggles[0].source);
        assert!(toggles[0].default_enabled, "运行期布尔默认渲染");
        let s = sql(p);
        assert!(s.contains("find_in_set"), "默认渲染包含 if 分支: {s}");
        // 关闭守卫开关 → if 分支剔除
        let off: std::collections::HashSet<String> = std::collections::HashSet::new();
        let s_off = generate(&p.statement, &RenderOptions { enabled_condition_ids: Some(&off), ..Default::default() }).sql;
        assert!(!s_off.contains("find_in_set"), "关闭后剔除: {s_off}");
    }

    #[test]
    fn else_guard_order_by_toggle() {
        let src = "if (flagHasKey) {\n    lqw.last(\" ORDER BY name\");\n} else {\n    lqw.orderByAsc(User::getAge);\n}";
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1);
        let p = &out[0];
        let toggles = crate::sqlgen::all_toggles(&p.statement);
        assert_eq!(toggles.len(), 2, "then/else 各一开关: {toggles:?}");
        let s = sql(p);
        assert!(s.contains("ORDER BY name"), "then 分支默认渲染: {s}");
        assert!(!s.contains("age ASC"), "else 分支默认不渲染: {s}");
        // 打开 else 开关（c2）、关闭 then（c1）→ 切换
        let mut set = std::collections::HashSet::new();
        set.insert("c2".to_string());
        let s2 = generate(&p.statement, &RenderOptions { enabled_condition_ids: Some(&set), ..Default::default() }).sql;
        assert!(s2.contains("age ASC") && !s2.contains("ORDER BY name"), "开关切换: {s2}");
    }

    #[test]
    fn same_var_across_methods_not_merged() {
        // 真实形态：两个方法各自声明并使用 lqw —— 跨方法域切分，不得合并
        let src = "class S {\n    void a() {\n        LambdaQueryWrapper<User> lqw = Wrappers.lambdaQuery();\n        lqw.eq(User::getName, \"a\");\n    }\n    void b() {\n        LambdaQueryWrapper<User> lqw = Wrappers.lambdaQuery();\n        lqw.eq(User::getAge, 1);\n    }\n}";
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 2, "跨方法同名变量各自成组: {out:?}");
        assert!(sql(&out[0]).contains("name = 'a'"), "{}", sql(&out[0]));
        assert!(sql(&out[1]).contains("age = 1"), "{}", sql(&out[1]));
    }

    #[test]
    fn merged_chain_full_scenario() {
        // 完整还原用户场景：多语句 + 布尔重载 + and 组 + if/else 排序
        let src = r#"lqw.eq(StringUtils.isNotBlank(bo.getCode()), User::getName, bo.getName());
lqw.like(StringUtils.isNotBlank(bo.getNick()), User::getEmail, bo.getEmail());
lqw.and(StringUtils.isNotBlank(bo.getNick()), wrapper -> wrapper
        .like(User::getName, bo.getKw())
        .or().like(User::getEmail, bo.getKw()));
if (bo.getSort() != null) {
    lqw.orderByAsc(User::getAge);
} else {
    lqw.orderByDesc(User::getId);
}
return lqw;"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "单预览: {out:?}");
        let p = &out[0];
        // 布尔重载 2 + and 组 1 + if 排序 2 = 5 个开关
        let toggles = crate::sqlgen::all_toggles(&p.statement);
        assert_eq!(toggles.len(), 5, "toggles: {toggles:?}");
        // id 全局唯一
        let ids: Vec<&str> = toggles.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["c1", "c2", "c3", "c4", "c5"], "{ids:?}");
        let s = sql(p);
        assert!(s.contains("name = ?"), "{s}");
        assert!(s.contains("email LIKE"));
        assert!(s.contains("OR"), "and 组内 or 链: {s}");
        assert!(s.contains("age ASC") && !s.contains("id DESC"), "then 排序默认、else 关: {s}");
        assert!(p.meta.contains("合并"), "meta: {}", p.meta);
    }

    #[test]
    fn merged_chain_where_shape_is_and_chain() {
        // 合并后条件是 AND 链（每条语句一个条件），非 17 条语句 N 个 preview
        let mut src = String::new();
        for i in 0..12 {
            src.push_str(&format!("lqw.eq(User::getName, {});\n", i));
        }
        let out = analyze_source(&src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "多语句 → 单 tab: {out:?}");
        let p = &out[0];
        let s = sql(p);
        for i in 0..12 {
            assert!(s.contains(&format!("name = {i}")), "{s}");
        }
        // 11 个 AND 连接
        assert_eq!(s.matches("AND").count(), 11, "{s}");
    }

    #[test]
    fn user_scenario_dict_allergen_merged() {
        // 用户真实代码（DictAllergen 查询构造）逐段还原：多语句 + and 组 + if/else 排序
        let src = r#"LambdaQueryWrapper<DictAllergen> lqw = Wrappers.lambdaQuery();
lqw.eq(StringUtils.isNotBlank(bo.getAllergenCode()), DictAllergen::getAllergenCode, bo.getAllergenCode());
lqw.like(StringUtils.isNotBlank(bo.getAllergenName()), DictAllergen::getAllergenName, bo.getAllergenName());
lqw.eq(bo.getSortNo() != null, DictAllergen::getSortNo, bo.getSortNo());
lqw.and(StringUtils.isNotBlank(bo.getSearchValue()), wrapper -> wrapper
        .like(DictAllergen::getAllergenCode, bo.getSearchValue())
        .or().like(DictAllergen::getAllergenName, bo.getSearchValue()));
if (StringUtils.isNotBlank(bo.getHospitalId())) {
    lqw.apply("  find_in_set (hospital_id,'" + bo.getHospitalId() + "')");
}
if (StringUtils.isNotBlank(bo.getAllergenName()) || StringUtils.isNotBlank(bo.getSearchValue())) {
    lqw.last(" ORDER BY allergen_name ");
}else{
    lqw.orderByAsc(DictAllergen::getSortNo);
}
return lqw;"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "单 tab: {out:?}");
        let p = &out[0];
        let s = sql(p);
        // 布尔重载条件（默认渲染）+ and 组（含 OR）都在
        assert!(s.contains("allergen_code = ?"), "{s}");
        assert!(s.contains("sort_no = ?"), "{s}");
        assert!(s.contains("allergen_name LIKE"), "{s}");
        assert!(s.contains(" OR "), "and 组内 or: {s}");
        // if 守卫默认渲染：find_in_set + last 排序；else 排序默认剔除
        assert!(s.contains("find_in_set"), "{s}");
        assert!(s.contains("ORDER BY allergen_name"), "{s}");
        assert!(!s.contains("sort_no ASC"), "{s}");
        // 开关：3 布尔重载 + 1 and 组 + 3 守卫（then×2 + else×1）= 7
        let toggles = crate::sqlgen::all_toggles(&p.statement);
        assert_eq!(toggles.len(), 7, "toggles: {toggles:?}");
        assert!(p.meta.contains("条语句合并"), "meta: {}", p.meta);
        assert!(p.meta.contains("守卫"), "meta: {}", p.meta);
        // 全关：WHERE 只剩恒真条件（全部被剔空）→ 无 WHERE
        let off: std::collections::HashSet<String> = std::collections::HashSet::new();
        let s_off = generate(&p.statement, &RenderOptions { enabled_condition_ids: Some(&off), ..Default::default() }).sql;
        assert!(!s_off.contains("WHERE"), "全关后无 WHERE: {s_off}");
        assert!(!s_off.contains("ORDER BY"), "全关后无排序: {s_off}");
    }

    #[test]
    fn if_guard_group_by_becomes_toggle() {
        // 用户真实场景（UpmsRoleVsMenu，0.3.1 前守卫下 groupBy 被整体丢弃并留
        // "未并入渲染" 警告）：整条链都在 if 守卫内时 GROUP BY 必须保留渲染。
        // 0.3.2 起 groupBy 有开关槽位：守卫转开关、默认启用、可勾选剔除。
        let src = r#"if (CollUtil.isNotEmpty(listedSystemIds)) {
    LambdaQueryWrapper<UpmsRoleVsMenu> lqwUrm = Wrappers.lambdaQuery(UpmsRoleVsMenu.class);
    lqwUrm.select(UpmsRoleVsMenu::getRoleId);
    lqwUrm.eq(UpmsRoleVsMenu::getInvalidFlag, ManageConstant.ZERO_INT);
    lqwUrm.in(UpmsRoleVsMenu::getListedSystemId, listedSystemIds);
    lqwUrm.in(UpmsRoleVsMenu::getHospitalId, List.of(bo.getHospitalId(), "-1"));
    lqwUrm.groupBy(UpmsRoleVsMenu::getRoleId);
    roleVsMenuMapper.selectObjs(lqwUrm, roleId -> roleId.toString());
}"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "单预览: {out:?}");
        let p = &out[0];
        // groupBy 不再留痕跳过（不得进未识别，也不再有“未并入渲染”警告）
        let unknown = match &p.statement {
            crate::model::SqlStatement::Select(s) => s.unknown_methods.clone(),
            _ => vec![],
        };
        assert!(
            unknown.iter().all(|u| !u.contains("groupBy") && !u.contains("未并入渲染")),
            "groupBy 必须正常并入渲染: {unknown:?}"
        );
        // 默认渲染：GROUP BY role_id 在，守卫来源开关挂上
        let s = sql(p);
        assert!(s.contains("SELECT role_id"), "{s}");
        assert!(s.contains("GROUP BY role_id"), "守卫内 groupBy 必须并入渲染: {s}");
        assert!(s.contains("listed_system_id IN"), "{s}");
        assert!(s.contains("hospital_id IN"), "{s}");
        let toggles = crate::sqlgen::all_toggles(&p.statement);
        let gb_toggles: Vec<_> = match &p.statement {
            crate::model::SqlStatement::Select(sel) => {
                sel.group_by.iter().filter_map(|g| g.toggle.as_ref()).collect()
            }
            _ => vec![],
        };
        assert_eq!(gb_toggles.len(), 1, "groupBy 挂守卫开关: {gb_toggles:?}");
        assert!(gb_toggles[0].default_enabled, "默认渲染（if 运行期真）");
        assert!(toggles.iter().any(|t| t.id == gb_toggles[0].id), "开关进全量列表: {toggles:?}");
        // 关闭该开关 → GROUP BY 整段剔除（模拟 if 假）
        let off: std::collections::HashSet<String> = std::collections::HashSet::new();
        let s_off = generate(
            &p.statement,
            &RenderOptions { enabled_condition_ids: Some(&off), ..Default::default() },
        )
        .sql;
        assert!(!s_off.contains("GROUP BY"), "关闭守卫开关后剔除 GROUP BY: {s_off}");
        // 条件也全关 → 无 WHERE（整条链都在守卫内的完整 else 模拟）
        assert!(!s_off.contains("WHERE"), "全关后无 WHERE: {s_off}");
    }

#[test]
    fn lambda_query_chain_select() {
        let src = r#"
            userMapper.selectList(
                new LambdaQueryWrapper<User>()
                    .eq(User::getName, name)
                    .gt(User::getAge, 18)
                    .likeRight(User::getEmail, "tom@")
                    .isNull(User::getDeptId)
                    .in(User::getStatus, Arrays.asList(1, 2, 3))
                    .between(User::getCreateTime, start, end)
                    .orderByDesc(User::getCreateTime)
                    .last("limit 10")
            );
        "#;
        let p = parse_one(src);
        assert_eq!(p.stmt_kind, "SELECT");
        let g = generate(&p.statement, &RenderOptions::default());
        assert!(g.sql.contains("SELECT *\nFROM user"), "{}", g.sql);
        assert!(g.sql.contains("WHERE name = ?"), "{}", g.sql);
        assert!(g.sql.contains("AND age > 18"), "{}", g.sql);
        assert!(g.sql.contains("AND email LIKE 'tom@%'"), "{}", g.sql);
        assert!(g.sql.contains("AND dept_id IS NULL"), "{}", g.sql);
        assert!(g.sql.contains("AND status IN (1, 2, 3)"), "{}", g.sql);
        assert!(g.sql.contains("AND create_time BETWEEN ? AND ?"), "{}", g.sql);
        assert!(g.sql.contains("ORDER BY create_time DESC"), "{}", g.sql);
        assert!(g.sql.contains("LIMIT 10"), "{}", g.sql);
        assert_eq!(g.params, vec!["name", "start", "end"]);
    }

    #[test]
    fn boolean_overload_toggle() {
        let src = r#"wrapper.eq(StrUtil.isNotBlank(name), User::getName, name).eq(false, User::getAge, 1)"#;
        let p = parse_one(src);
        let g = generate(&p.statement, &RenderOptions::default());
        assert!(g.sql.contains("name = ?"), "{}", g.sql);
        assert!(!g.sql.contains("age = 1"), "{}", g.sql);
        let mut set = std::collections::HashSet::new();
        set.insert("c2".to_string());
        let g2 = generate(&p.statement, &RenderOptions { enabled_condition_ids: Some(&set), ..Default::default() });
        assert!(g2.sql.contains("age = 1"), "{}", g2.sql);
    }

    #[test]
    fn or_grouping() {
        let src = r#"w.eq(User::getAge, 1).or().eq(User::getName, "Tom").orderByAsc(User::getId)"#;
        let p = parse_one(src);
        let s = sql(&p);
        assert!(s.contains("(age = 1 OR name = 'Tom')"), "{}", s);
        assert!(s.contains("ORDER BY id ASC"), "{}", s);
    }

    #[test]
    fn nested_lambda_group() {
        let src = r#"w.eq(User::getId, 1).and(nw -> nw.like(User::getName, "a").or().eq(User::getAge, 2))"#;
        let p = parse_one(src);
        let s = sql(&p);
        assert!(s.contains("AND (name LIKE '%a%' OR age = 2)"), "{}", s);
    }

    #[test]
    fn nested_lambda_block_group() {
        let src = r#"w.eq(User::getId, 1).and(nw -> { nw.like(User::getName, "a"); nw.eq(User::getAge, 2); })"#;
        let p = parse_one(src);
        let s = sql(&p);
        assert!(s.contains("AND (name LIKE '%a%' AND age = 2)"), "{}", s);
    }

    #[test]
    fn update_with_sets() {
        let src = r#"userMapper.update(null, new LambdaUpdateWrapper<User>().set(User::getStatus, 2).setSql("score = score + 1").eq(User::getId, id))"#;
        let p = parse_one(src);
        assert_eq!(p.stmt_kind, "UPDATE");
        let s = sql(&p);
        assert!(s.contains("UPDATE user"), "{}", s);
        assert!(s.contains("SET status = 2, score = score + 1"), "{}", s);
        assert!(s.contains("WHERE id = ?"), "{}", s);
    }

    #[test]
    fn delete_and_apply() {
        let src = r#"service.remove(new QueryWrapper<User>().eq("del_flag", 1).apply("(a, b) > ({0}, {1})", x, y))"#;
        let p = parse_one(src);
        assert_eq!(p.stmt_kind, "DELETE");
        let g = generate(&p.statement, &RenderOptions::default());
        assert!(g.sql.contains("DELETE FROM user"), "{}", g.sql);
        assert!(g.sql.contains("del_flag = 1"), "{}", g.sql);
        assert!(g.sql.contains("(a, b) > (?, ?)"), "{}", g.sql);
        assert_eq!(g.params, vec!["x", "y"]);
    }

    #[test]
    fn string_query_wrapper_select_group_having() {
        let src = r#"new QueryWrapper<User>().select("id", "name").eq("age", 18).groupBy("dept_id").having("count(*) > {0}", 3)"#;
        let p = parse_one(src);
        let s = sql(&p);
        assert!(s.contains("SELECT id, name"), "{}", s);
        assert!(s.contains("GROUP BY dept_id"), "{}", s);
        assert!(s.contains("HAVING count(*) > ?"), "{}", s);
    }

    #[test]
    fn entity_resolution_and_columns() {
        let mut entities = HashMap::new();
        entities.insert(
            "User".to_string(),
            TableInfo {
                entity_class_name: "User".into(),
                table_name: "sys_user".into(),
                columns: vec!["id".into(), "user_name".into(), "age".into()],
                ..Default::default()
            },
        );
        let src = r#"userMapper.selectList(new LambdaQueryWrapper<User>().eq(User::getUserName, "Tom"))"#;
        let out = analyze_source(src, &entities, &ParseSettings::default());
        let g = generate(&out[0].statement, &RenderOptions::default());
        assert!(g.sql.contains("FROM sys_user"), "{}", g.sql);
        assert!(g.sql.contains("SELECT id, user_name, age"), "{}", g.sql);
        assert!(g.sql.contains("user_name = 'Tom'"), "{}", g.sql);
    }

    #[test]
    fn entity_suffix_decor() {
        let mut settings = ParseSettings::default();
        settings.decor.strip_suffixes = "Entity;DO".into();
        settings.decor.add_prefix = "t_".into();
        let src = r#"new LambdaQueryWrapper<UserEntity>().eq(UserEntity::getName, n)"#;
        let out = analyze_source(src, &HashMap::new(), &settings);
        let s = generate(&out[0].statement, &RenderOptions::default()).sql;
        assert!(s.contains("FROM t_user"), "{}", s);
    }

    #[test]
    fn select_count_consumer() {
        let src = r#"userMapper.selectCount(new LambdaQueryWrapper<User>().eq(User::getAge, 18))"#;
        let p = parse_one(src);
        let s = sql(&p);
        assert!(s.contains("SELECT COUNT(*)"), "{}", s);
    }

    #[test]
    fn english_meta_and_separator() {
        // 英文模式：meta 与分隔符英文化，语句模型不变
        let src = r#"
            LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();
            w.eq(User::getName, "Tom");
            w.eq(User::getAge, 18);
            userMapper.selectList(w);
        "#;
        let zh = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        let en = analyze_source_lang(src, &HashMap::new(), &ParseSettings::default(), crate::i18n::Lang::En);
        assert_eq!(zh.len(), en.len());
        assert_eq!(zh[0].stmt_kind, en[0].stmt_kind);
        assert_eq!(sql(&zh[0]), sql(&en[0]), "SQL 与语言无关");
        assert!(en[0].meta.contains("consumer selectList"), "{}", en[0].meta);
        assert!(en[0].meta.contains("merged 2 statements"), "{}", en[0].meta);
        assert!(!en[0].meta.contains('；'), "{}", en[0].meta);
        assert!(zh[0].meta.contains("合并"), "{}", zh[0].meta);
    }

    #[test]
    fn wrapper_var_chain_and_statements_in_block() {
        // 多语句、if 块内链、工厂根
        let src = r#"
            LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();
            w.eq(User::getName, name);
            w.orderByDesc(User::getId);
            userMapper.selectList(w);
        "#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        // w.eq / w.orderByDesc 两条独立链 + selectList(w)（w 是变量参数，is_wrapper_chain 为 false 不识别）
        assert!(!out.is_empty(), "should find standalone chains");
        let all = out.iter().map(|p| sql(p)).collect::<Vec<_>>().join("\n");
        assert!(all.contains("WHERE name = ?"), "{}", all);
        assert!(all.contains("ORDER BY id DESC"), "{}", all);
    }

    #[test]
    fn exists_subquery_and_insql() {
        let src = r#"new LambdaQueryWrapper<User>().exists("SELECT 1 FROM dept d WHERE d.id = user.dept_id").inSql(User::getId, "SELECT uid FROM rel WHERE type = 3")"#;
        let p = parse_one(src);
        let s = sql(&p);
        assert!(s.contains("EXISTS (SELECT 1 FROM dept d WHERE d.id = user.dept_id)"), "{}", s);
        assert!(s.contains("id IN (SELECT uid FROM rel WHERE type = 3)"), "{}", s);
    }

    #[test]
    fn unknown_method_left_trace() {
        let src = r#"new LambdaQueryWrapper<User>().eq(User::getId, 1).unknownCustom(User::getName, "x")"#;
        let p = parse_one(src);
        match &p.statement {
            SqlStatement::Select(s) => {
                assert_eq!(s.unknown_methods, vec!["unknownCustom(User::getName, \"x\")"]);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn in_with_runtime_bool_flag() {
        // in(cond, col, coll) 布尔重载：CollUtil.isNotEmpty 等判空调用作首参时
        // 应剥离为条件开关并默认渲染，不得整条丢弃进 unknown
        let src = r#"new LambdaQueryWrapper<User>().in(CollUtil.isNotEmpty(bo.getIds()), User::getId, bo.getIds())"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        let g = generate(&out[0].statement, &RenderOptions::default());
        assert!(g.sql.contains("id IN (?)"), "sql: {}", g.sql);
        match &out[0].statement {
            SqlStatement::Select(s) => {
                assert!(s.unknown_methods.is_empty(), "unknown: {:?}", s.unknown_methods);
                let t = s.conditions[0].toggle().as_ref().expect("应有条件开关");
                assert!(t.default_enabled, "运行期条件默认渲染");
                assert!(t.source.contains("CollUtil.isNotEmpty(bo.getIds())"), "source: {}", t.source);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn between_with_runtime_bool_flag() {
        // between(cond, col, lo, hi) 4 参布尔重载同源
        let src = r#"new LambdaQueryWrapper<User>().between(StringUtils.isNotBlank(bo.getRange()), User::getAge, lo, hi)"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        let g = generate(&out[0].statement, &RenderOptions::default());
        assert!(g.sql.contains("age BETWEEN ? AND ?"), "sql: {}", g.sql);
    }

    #[test]
    fn in_plain_varargs_still_works() {
        // 无布尔首参的可变参数 in(col, v1, v2) 不受布尔启发影响
        let src = r#"new LambdaQueryWrapper<User>().in(User::getStatus, 1, 2)"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        let g = generate(&out[0].statement, &RenderOptions::default());
        assert!(g.sql.contains("status IN (1, 2)"), "sql: {}", g.sql);
    }

    #[test]
    fn lambda_block_consumer_in_method() {
        let src = r#"userMapper.selectPage(page, new LambdaQueryWrapper<User>().eq(User::getAge, 1))"#;
        let p = parse_one(src);
        assert!(p.meta.contains("selectPage"));
        let s = sql(&p);
        assert!(s.contains("WHERE age = 1"), "{}", s);
    }

    #[test]
    fn consumer_stream_suffix_not_a_wrapper_chain() {
        // 用户现场（FeignYjkUserServiceImpl，0.3.2 报警）：消费方调用后接
        // .stream().flatMap().distinct().toList() Java Stream 后缀，链尾 toList
        // 不在消费方名单 → 消费方识别曾被整条绕过；Stream 的 distinct() 又与
        // Wrapper distinct 撞名 → 生成以 mapper 变量为根的垃圾预览
        // （SELECT DISTINCT * FROM ?）。修复后：消费方在链上定位（不限链尾），
        // lqwRvm 组挂 selectObjs 判型，垃圾预览不再产生。
        let src = r#"if (CollUtil.isNotEmpty(roleIds)) {
    LambdaQueryWrapper<UpmsRoleVsMenu> lqwRvm = Wrappers.lambdaQuery(UpmsRoleVsMenu.class);
    lqwRvm.in(UpmsRoleVsMenu::getRoleId, roleIds);
    lqwRvm.eq(UpmsRoleVsMenu::getInvalidFlag, 0);
    lqwRvm.select(UpmsRoleVsMenu::getListedSystemId);
    List<String> listedSystemIds = roleVsMenuMapper.selectObjs(lqwRvm, o -> o.toString())
        .stream().flatMap(s -> Arrays.stream(s.split(","))).distinct().toList();
}"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "仅 lqwRvm 一个预览: {out:?}");
        let p = &out[0];
        assert_eq!(p.root_text, "lqwRvm", "根是 Wrapper 变量");
        assert!(p.meta.contains("selectObjs"), "组挂消费方判型: {}", p.meta);
        let s = sql(p);
        assert!(s.contains("SELECT listed_system_id"), "{s}");
        assert!(s.contains("FROM upms_role_vs_menu"), "{s}");
        assert!(s.contains("role_id IN"), "{s}");
        // 垃圾形态不得出现
        assert!(!s.contains("DISTINCT"), "Stream distinct 不得混入 SQL: {s}");
        assert!(!s.contains("FROM ?"), "不得有表名占位: {s}");
        let unknown = match &p.statement {
            crate::model::SqlStatement::Select(sel) => sel.unknown_methods.clone(),
            _ => vec![],
        };
        assert!(
            unknown.iter().all(|u| !u.contains("selectObjs") && !u.contains("stream") && !u.contains("toList")),
            "消费点与 stream 后缀不留痕: {unknown:?}"
        );
    }

    #[test]
    fn plain_stream_chain_is_not_a_wrapper_chain() {
        // 普通 Java Stream 链：distinct 撞名防护（无消费方、无 Wrapper 信号 → 不生成预览）
        let src = r#"List<String> ids = sysUserVos.stream().map(vo -> vo.getUserName()).distinct().toList();"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert!(out.is_empty(), "纯 Stream 链不得生成预览: {out:?}");
    }

    #[test]
    fn mapper_exists_wrapper_is_consumer() {
        // BaseMapper.exists(Wrapper)（MyBatis-Plus 3.5.x）与 Wrapper 条件方法 exists("sql") 撞名：
        // 实参是内联 Wrapper 链 → 消费方（存在性 SELECT）；字符串实参 → 条件方法（exists_subquery 测试覆盖）。
        let src = r#"boolean has = userMapper.exists(new LambdaQueryWrapper<SysUser>().eq(SysUser::getUserName, name));"#;
        let out = analyze_source(src, &HashMap::new(), &ParseSettings::default());
        assert_eq!(out.len(), 1, "单预览: {out:?}");
        let p = &out[0];
        assert!(p.meta.contains("exists"), "消费方判型: {}", p.meta);
        let s = sql(p);
        assert!(s.contains("FROM sys_user"), "{s}");
        assert!(s.contains("user_name = ?"), "{s}");
    }
}
