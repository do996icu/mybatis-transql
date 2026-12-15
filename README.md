# MyBatis TransQL

为 [OpenIDEA](https://github.com/l0ng-ai/openidea) 打造的 MyBatis-Plus SQL 可视化插件——**写代码时就看见最终 SQL**，不用启动应用、不用连数据库。

静态分析 Wrapper 链与 Mapper XML，还原为可执行 SQL；动态条件可勾选、参数可回填、结果可跳回源码，还能把 SQL 日志反向还原、把 SQL 反向生成 Wrapper Java 代码，并在写代码当下给出面向生产的索引建议。

```sql
-- LambdaQueryWrapper 链 → 源码里长这样：
lqw.eq(StringUtils.isNotBlank(bo.getAllergenCode()), DictAllergen::getAllergenCode, bo.getAllergenCode());
lqw.like(StringUtils.isNotBlank(bo.getMemo()), DictAllergen::getMemo, bo.getMemo());
if (StringUtils.isNotBlank(bo.getHospitalId())) {
    lqw.apply(" find_in_set(hospital_id, '" + bo.getHospitalId() + "')");
}

-- 面板里立刻变成这样（if/布尔守卫自动转成动态开关）：
SELECT serial_id, allergen_code, ..., memo, sort_no, status
FROM dict_allergen
WHERE allergen_code = ?
    AND memo LIKE ?
    AND find_in_set(hospital_id, '?')
```

## 功能特性

### Wrapper → SQL（静态还原）

- **链形态全覆盖**：`LambdaQueryWrapper` / `QueryWrapper` / `UpdateWrapper` / `DeleteWrapper`、`Wrappers.lambdaQuery()` 工厂、`new` 构造、消费方调用（`selectList` / `selectPage` / `selectObjs` / `selectVoList` / `exists(Wrapper)` / `update` / `delete` …，按链上任意位置识别）自动判型
- **条件方法族**：`eq/ne/gt/ge/lt/le`、`like` 族、`in/notIn`、`between`、`isNull/isNotNull`、`apply/applyFunc`、`exists`、`and/or/nested/not/func` 嵌套组、`orderBy` 族、`groupBy`、`having`、`last`（含 LIMIT 特判）、`first`、`distinct`、`select`、`set/setSql`
- **同一变量多语句自动合并**：一个方法里 `lqw.eq(...)` 写十行十条语句，合并为**一个预览**（跨方法同名变量依作用域切分，互不串扰）
- **if/else 守卫转动态开关**：`if (cond) { lqw.apply(...) }` 的守卫条件自动转为面板开关，`else` 分支默认关闭；布尔重载 `eq(cond, col, val)` 与 `and(cond, w -> ...)` 同样生成开关；守卫内的 `groupBy` 亦转开关（关闭即剔除 GROUP BY 段）
- **Java Stream 后缀不误判**：`selectObjs(w, λ).stream().flatMap(...).distinct().toList()` 正确按消费方处理，纯 Stream 链不产生预览
- **参数对照表**：每个 `?` 对应的来源表达式一目了然，可手动回填触发重渲染
- **未识别方法留痕**：不认识的方法（如自定义扩展）以 `method(args...)` 形式列出，不静默丢弃

### 索引建议（面向生产）

- 预览 SQL 下方给出**方言化索引建议**：组合索引 DDL（等值/IN 前置、范围列殿后、ORDER BY 追加、列数上限）、覆盖索引、隐式类型转换、左/双侧通配 LIKE、OR 条件、深分页、范围列与 ORDER BY 冲突、`_id` 列唯一索引核实
- **六方言**按设置指定：MySQL / TiDB / PostgreSQL / Oracle / 达梦 / OceanBase——DDL 语法与注意事项（索引长度限制、函数索引、IndexMerge、全文检索替代方案）逐方言生成，规则对照官方文档
- 实体字段类型回读（列名 → Java 类型）支撑隐式转换判定；主键等值（`@TableId`）自动识别，命中聚簇索引不再给冗余索引建议
- 建议 DDL 一键复制，面板徽章直达方言设置

### XML → SQL（动态标签渲染）

- `<if>` / `<choose>/<when>/<otherwise>` / `<where>` / `<set>` / `<foreach>` / `<bind>` / `<trim>` / `<include>` + `<sql>` 片段引用；`refid` 带命名空间前缀时自动从项目定位外部 Mapper XML 展开（限深 4）
- `test` 表达式静态不可定值时默认渲染该分支，面板按分支勾选回看；`#{}` / `${}` 参数收集与类型提示；`<foreach>` 集合按示例展开
- **注解 SQL 预览**：`@Select` / `@Update` / `@Delete` 注解（含 `<script>` 动态标签）右键即渲染
- **面板自动感测**：打开面板（或从后台切回）时，焦点在 Mapper XML 即自动解析填充 XML 页签，无需手动跑命令

### 静态检查器

- 四条规则：`${}` 注入点（ORDER BY 动态列降级）、`eq(col, null)` 恒假、裸 UPDATE/DELETE 无 WHERE（`last("LIMIT n")` 降级）、数字型 `!= ''` 误判 0 为空
- 检查页签分级（高/低风险）展示，逐条跳回源码；规则可在设置中独立开关

### 日志还原（Prepare/Parameters → SQL）

- 粘贴或选中 MyBatis 运行日志（`Preparing:` + `Parameters:`），按类型标注回填真实值：字符串/时间加引号转义、数字原样、`null → NULL`
- 识别不了的参数保留 `?` 并计数提示

### SQL → Java（反向生成）

- SELECT / UPDATE / DELETE → `QueryWrapper` / `LambdaQueryWrapper` 链式代码
- WHERE 层级（AND/OR 嵌套）、IN / BETWEEN / LIKE / NULL、GROUP BY / ORDER BY / LIMIT 全映射
- 子查询 → `inSql` / `apply` 透传；无法映射的结构（JOIN、函数列等）给降级说明

### 面板与编辑器联动

- **行号槽双向跳转**：XML 语句行 ↔ Mapper.java 接口方法，gutter 鸟标图标点击直达（Ctrl/Cmd+点击语句 id 同目标）
- 条件来源、参数来源、查询链根、XML 语句、接口方法**全部可点击跳转**回编辑器对应位置（选中 + 滚动到视野）
- 多条链以标签切换；XML 多语句平铺按钮（尾段方法名 + 语句类型），按钮内跳转图标直达 Mapper.java 接口方法
- 底部工具窗常驻五个页签：**Wrapper** / **XML** / **日志还原** / **SQL → Java** / **检查**
- **中英双语**：面板/通知/建议文案跟随 IDE 语言，可设置强制指定，面板内可即时切换
- 面板 ⚙ 按钮直达本插件设置页

## 安装

### 从插件市场安装

OpenIDEA → `Ctrl+Alt+S` → **Plugins** → 搜索 **MyBatis TransQL** → 安装，重启 IDE。

### 从插件包安装（本地分发）

1. 下载 [Releases](../../releases) 中的 `felix.mybatis-transql-<version>.oiplugin`
2. OpenIDEA → `Ctrl+Alt+S` → **Plugins** → 齿轮菜单 → **从插件包文件安装…** → 选择 .oiplugin
3. 授权对话框确认权限（见下方[权限说明](#权限说明)），重启 IDE

### 从源码构建

```sh
# 需要 Rust（rustup）与 wasm32-wasip2 目标
rustup target add wasm32-wasip2

cargo build --release --target wasm32-wasip2
# 产物：target/wasm32-wasip2/release/mybatis_transql.wasm → 拷贝到 dist/plugin.wasm
```

测试：

```sh
cargo test            # 146 个单元测试 + 32 个集成测试
```

## 使用

| 动作 | 入口 |
|---|---|
| 预览 Wrapper 最终 SQL | Java 文件右键 → **MyBatis TransQL: Preview Wrapper SQL**，或 `Alt+Shift+Q` |
| 预览 Mapper XML 动态 SQL | XML 文件右键 → **MyBatis TransQL: Preview Mapper XML SQL**，或点开面板自动感测 |
| 预览注解 SQL | Java 接口内右键 → **MyBatis TransQL: Preview annotation SQL** |
| 运行 SQL 静态检查 | Java/XML 文件右键 → **MyBatis TransQL: Run SQL checks** |
| 还原 SQL 日志 | 日志文本右键 → **MyBatis TransQL: Restore SQL log**，或在面板粘贴 |
| 选中的 SQL 转 Java | 选中 SQL → 右键 → **MyBatis TransQL: SQL to Java**，或 `Alt+Shift+J` |
| XML ↔ Java 互跳 | 行号槽鸟标图标点击 / Ctrl+点击语句 id（XML 语句行 ↔ Mapper.java 方法行） |
| 打开面板 | 状态栏 **SQL** 按钮，或命令面板搜「MyBatis TransQL: Open panel」 |

在 Wrapper 链或多条语句处选中（或直接全文）运行预览即可；同一方法内的多条链语句会合并展示。

## 插件设置

设置 → 插件 → MyBatis TransQL：

| 设置 | 说明 | 默认 |
|---|---|---|
| 界面语言 | auto（跟随 IDE）/ 中文 / English | `auto` |
| 实体类名 → 表名推断策略 | `snake`：`BikeDeviceInfo` → `bike_device_info`；`camel`：仅首字母小写 | `snake` |
| 剥掉的类名后缀（`;` 分隔） | 如 `Entity;DO;PO`（与 MyBatis-Plus 行为一致，默认不剥） | 空 |
| 表名前缀 / 后缀 | 推断后追加的修饰 | 空 |
| SQL → Java 默认实体类名 | 生成代码中的类名，面板中可改 | `Entity` |
| 索引建议：数据库方言 | MySQL / TiDB / PostgreSQL / Oracle / 达梦 / OceanBase | `MySQL` |
| 检查：${} 注入点（可关） | ORDER BY 动态列降为低风险 | 开 |
| 检查：eq(col, null) 恒假（可关） | `eq/ne/gt/...` 传入字面量 null | 开 |
| 检查：裸 UPDATE/DELETE（可关） | 无 WHERE 的写入语句 | 开 |
| 检查：数字型 != ''（可关） | test 中数值属性带 `!= ''` 误判 0 为空 | 开 |

## 权限说明

全部为本机静态解析，**不联网、不连数据库、不执行 SQL**。

| 能力 | 级别 | 用途 |
|---|---|---|
| `editor.read`（必需） | 低 | 读取当前 Java/XML 文本与选区、跳转定位、行号槽标记 |
| `project.read`（必需） | 低 | 读取 Mapper XML、实体类源码以解析表名列集与主键、跨文件 include 定位 |
| `storage`（必需） | 低 | 记住面板最近输入 |
| `editor.write`（可选） | 中 | 把生成的 Java 代码写回编辑器 |
| `clipboard`（可选） | 低 | 复制 SQL / Java / DDL 结果到剪贴板 |

## 项目结构

```
mybatis-transql/
├── plugin.toml            # 插件清单（命令/菜单/视图/设置/能力/行号槽声明）
├── Cargo.toml             # Rust crate（SDK 官方 git 依赖，锁 v0.1.56）
├── settings.schema.json   # 设置页 schema
├── src/
│   ├── lib.rs             # 插件入口：命令分发 + 视图协议 + provider 注册
│   ├── panel.rs           # 面板状态机 + webview 消息协议 + 源码定位
│   ├── java/              # Java 文本级解析（词法 → 表达式 → Wrapper 链合并）
│   ├── xml/               # Mapper XML 动态标签解析与渲染
│   ├── annotation.rs      # @Select/@Update/@Delete 注解 SQL 解析
│   ├── entity.rs          # 实体扫描（@TableName/@TableField/@TableId/字段类型）
│   ├── names.rs           # 驼峰⇄下划线与表名修饰
│   ├── model.rs           # 语句模型（条件树/开关/占位参数/开关槽位）
│   ├── sqlgen.rs          # SQL 渲染器（开关过滤/参数回填）
│   ├── index_advisor.rs   # 索引建议引擎（六方言规则）
│   ├── markers.rs         # 行号槽双向跳转（XML 语句行 ↔ Mapper.java 方法行）
│   ├── check.rs           # 静态检查器（注入/恒假/裸写/类型误用）
│   ├── i18n.rs            # 中英双语词典（ZH/EN key 对齐由单测强制）
│   └── reverse/           # 日志还原 + SQL → Java 反向生成
├── web/index.html         # 面板 UI（自包含单文件）
├── locales/               # 命令标题/状态栏提示翻译 catalog
├── icons/                 # 插件图标（MyBatis 鸟标）
├── tests/integration.rs   # 端到端集成测试（SDK mock host）
└── dist/plugin.wasm       # 构建产物（安装/打包用）
```

## License

[Apache-2.0](LICENSE)

> AI生成
