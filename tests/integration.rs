//! 端到端集成测试：命令 → 面板状态 → webview 消息协议（SDK mock host）。
//!
//! 覆盖：Wrapper 解析命令、XML 预览命令、web 消息往返（wrapper-render 双向重渲染）、
//! 日志还原、SQL → Java、能力缺失时的行为。

use openidea_plugin::mock::MockHost;
use openidea_plugin::views::{ViewEvent, Views};
use openidea_plugin::{Error, Plugin};

use mybatis_transql::Main;

fn wrapper_source() -> String {
    r#"
        List<User> users = userMapper.selectList(
            new LambdaQueryWrapper<User>()
                .eq(User::getName, name)
                .gt(User::getAge, 18)
                .in(User::getStatus, Arrays.asList(1, 2))
                .orderByDesc(User::getCreateTime)
                .last("limit 10")
        );
    "#
    .to_string()
}

#[test]
fn preview_wrapper_command_fills_panel_and_posts_show() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor("/project/UserService.java", "java", &wrapper_source(), &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    let result = plugin.run_command("preview-wrapper", &ctx, None).unwrap();
    assert!(result.is_some(), "should report the parsed chain count");

    // show 消息已推给 web view：reveal + message
    assert!(mock.revealed_views().iter().any(|v| v == "mybatis-transql"), "view revealed");
    let msgs = mock.view_messages();
    let show = msgs.iter().find(|(v, _)| v == "mybatis-transql").map(|(_, m)| m.clone()).unwrap();
    assert!(show.contains("\"tab\":\"wrapper\""), "show message: {show}");
    assert!(show.contains("\"stmtKind\":\"SELECT\""), "show message: {show}");
    assert!(show.contains("FROM user"), "show message: {show}");
    assert!(show.contains("LIMIT 10"), "show message: {show}");
}

#[test]
fn wrapper_render_roundtrip_with_toggles_and_fills() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor(
        "/project/UserService.java",
        "java",
        r#"w.eq(flag ? a : b, User::getName, name).eq(false, User::getAge, 1)"#,
        &[],
    );

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    // 页面消息：保持 c1 开启（运行期默认渲染）+ 勾选 c2（恢复 false 条件）+ 回填第一个
    // 参数。enabled 为 UI 全量勾选集（与 web/index.html currentEnabled() 协议一致）。
    let req = r#"{"op":"wrapper-render","selected":0,"enabled":["c1","c2"],"fills":["Tom"]}"#;
    Views::handle(&mut plugin, "mybatis-transql", ViewEvent::Message(req.to_string()), &ctx).unwrap();

    let msgs = mock.view_messages();
    let last = msgs.iter().rev().find(|(v, _)| v == "mybatis-transql").map(|(_, m)| m.clone()).unwrap();
    assert!(last.contains("\"type\":\"updated\""), "reply: {last}");
    assert!(last.contains("age = "), "勾选后恢复 false 条件: {last}");
    assert!(last.contains("'Tom'"), "回填值进 SQL: {last}");
}

#[test]
fn build_query_wrapper_with_serial_uid_and_conditional_in() {
    // 现场反馈场景（0.2.1）：
    // 1) 实体含 serialVersionUID —— SELECT 不得出现 serial_version_uid；
    // 2) in(CollUtil.isNotEmpty(...), col, coll) 布尔重载 —— 应渲染 IN 占位并生成开关，
    //    而不是整条丢弃进 unknown（底部 ⚠ 留痕消失）。
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/entity/UpmsPatVsInsurance.java",
        concat!(
            "public class UpmsPatVsInsurance {\n",
            "    private static final long serialVersionUID = 1L;\n",
            "    private Long insuranceTypeId;\n",
            "    private Long patId;\n",
            "    private String patInHosId;\n",
            "    private String registerId;\n",
            "    private String outOrIn;\n",
            "    private String insuranceTypeCode;\n",
            "    private String insuranceTypeName;\n",
            "}\n",
        ),
    );
    let java = concat!(
        "private LambdaQueryWrapper<UpmsPatVsInsurance> buildQueryWrapper(UpmsPatVsInsuranceBo bo) {\n",
        "    Map<String, Object> params = bo.getParams();\n",
        "    LambdaQueryWrapper<UpmsPatVsInsurance> lqw = Wrappers.lambdaQuery();\n",
        "    lqw.in(CollUtil.isNotEmpty(bo.getPatIds()), UpmsPatVsInsurance::getPatId, bo.getPatIds());\n",
        "    lqw.eq(bo.getPatId() != null, UpmsPatVsInsurance::getPatId, bo.getPatId());\n",
        "    lqw.eq(StringUtils.isNotBlank(bo.getPatInHosId()), UpmsPatVsInsurance::getPatInHosId, bo.getPatInHosId());\n",
        "    lqw.eq(StringUtils.isNotBlank(bo.getRegisterId()), UpmsPatVsInsurance::getRegisterId, bo.getRegisterId());\n",
        "    lqw.eq(StringUtils.isNotBlank(bo.getOutOrIn()), UpmsPatVsInsurance::getOutOrIn, bo.getOutOrIn());\n",
        "    lqw.eq(StringUtils.isNotBlank(bo.getInsuranceTypeCode()), UpmsPatVsInsurance::getInsuranceTypeCode, bo.getInsuranceTypeCode());\n",
        "    lqw.like(StringUtils.isNotBlank(bo.getInsuranceTypeName()), UpmsPatVsInsurance::getInsuranceTypeName, bo.getInsuranceTypeName());\n",
        "    return lqw;\n",
        "}",
    );
    mock.open_editor("/project/UpmsPatVsInsuranceService.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(!show.contains("serial_version_uid"), "static 字段不得映射成列：{show}");
    assert!(show.contains("pat_id IN (?)"), "布尔重载 in 应渲染：{show}");
    assert!(show.contains("pat_id = ?"), "show: {show}");
    assert!(show.contains("pat_in_hos_id = ?"), "show: {show}");
    assert!(show.contains("register_id = ?"), "show: {show}");
    assert!(show.contains("insurance_type_code = ?"), "show: {show}");
    assert!(show.contains("insurance_type_name LIKE"), "show: {show}");
    assert!(show.contains("FROM upms_pat_vs_insurance"), "show: {show}");
}

#[test]
fn preview_xml_command() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let xml = r#"<mapper namespace="com.x.UserMapper">
        <sql id="cols">id, name</sql>
        <select id="listUser">SELECT <include refid="cols"/> FROM user
            <where>
                <if test="name != null">AND name = #{name}</if>
            </where>
        </select>
    </mapper>"#;
    mock.open_editor("/project/UserMapper.xml", "xml", xml, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-xml", &ctx, None).unwrap();

    let msgs = mock.view_messages();
    let show = msgs.iter().rev().find(|(v, _)| v == "mybatis-transql").map(|(_, m)| m.clone()).unwrap();
    assert!(show.contains("\"tab\":\"xml\""), "show: {show}");
    assert!(show.contains("com.x.UserMapper.listUser"), "show: {show}");
    assert!(show.contains("SELECT id, name FROM user WHERE name = ?"), "show: {show}");
}

#[test]
fn restore_log_command_via_editor() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage", "clipboard"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor(
        "/project/app.log",
        "text",
        "Preparing: SELECT * FROM user WHERE name = ? AND age > ?\nParameters: Tom(String), 18(Integer)",
        &[],
    );

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("restore-log", &ctx, None).unwrap();

    let msgs = mock.view_messages();
    let show = msgs.iter().rev().find(|(v, _)| v == "mybatis-transql").map(|(_, m)| m.clone()).unwrap();
    assert!(show.contains("\"tab\":\"log\""), "show: {show}");
    assert!(show.contains("name = 'Tom' AND age > 18"), "show: {show}");
}

#[test]
fn sql_to_java_command_from_selection() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage", "clipboard"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor(
        "/project/a.sql",
        "sql",
        "SELECT id, name FROM user WHERE name = 'Tom' AND age > 18",
        &[(0, 0, 0, 40)],
    );

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("sql-to-java", &ctx, None).unwrap();

    let msgs = mock.view_messages();
    let show = msgs.iter().rev().find(|(v, _)| v == "mybatis-transql").map(|(_, m)| m.clone()).unwrap();
    assert!(show.contains("\"tab\":\"java\""), "show: {show}");
    assert!(show.contains(".eq("), "show: {show}");
}

#[test]
fn xml_render_op_switches_statement_and_filters_flags() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let xml = r#"<mapper>
        <select id="a">SELECT 1 FROM t <where><if test="x != null">AND x = #{x}</if></where></select>
        <select id="b">SELECT 2 FROM t</select>
    </mapper>"#;
    mock.open_editor("/project/M.xml", "xml", xml, &[]);
    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-xml", &ctx, None).unwrap();

    // 关闭 f1 条件
    let req = r#"{"op":"xml-render","stmtId":"a","enabled":[]}"#;
    Views::handle(&mut plugin, "mybatis-transql", ViewEvent::Message(req.to_string()), &ctx).unwrap();
    let msgs = mock.view_messages();
    let last = msgs.iter().rev().find(|(v, _)| v == "mybatis-transql").map(|(_, m)| m.clone()).unwrap();
    assert!(last.contains("\"type\":\"updated\""), "reply: {last}");
    assert!(last.contains("SELECT 1 FROM t"), "剔除条件后无 WHERE：{last}");
    assert!(!last.contains("WHERE"), "reply: {last}");

    // 切换语句 b
    let req2 = r#"{"op":"xml-render","stmtId":"b","enabled":[]}"#;
    Views::handle(&mut plugin, "mybatis-transql", ViewEvent::Message(req2.to_string()), &ctx).unwrap();
    let msgs2 = mock.view_messages();
    let last2 = msgs2.iter().rev().find(|(v, _)| v == "mybatis-transql").map(|(_, m)| m.clone()).unwrap();
    assert!(last2.contains("SELECT 2 FROM t"), "切换语句 b：{last2}");
}

#[test]
fn duplicate_lqw_statements_merge_into_single_tab() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    // 同方法内多条 lqw 语句：合并为一个 tab（动态条件在面板内勾选切换）
    let src = "lqw.eq(User::getName, name);\nfoo();\nlqw.eq(User::getAge, 18);";
    mock.open_editor("/project/Svc.java", "java", src, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    // 单预览：不再按语句出 N 个 tab
    assert!(show.contains("\"rootText\":\"lqw\""), "合并为单链: {show}");
    assert!(!show.contains("2. lqw"), "不应有多 tab: {show}");
    // 首链 rootPos 定位第 1 行
    assert!(show.contains("\"rootPos\":[0,0,3]"), "rootPos: {show}");
    // 两条条件都进 SQL
    assert!(show.contains("name = ?"), "条件1: {show}");
    assert!(show.contains("age = 18"), "条件2: {show}");
}

#[test]
fn open_settings_op_opens_plugin_settings_node() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    let mut plugin = Main::default();
    let ctx = mock.invocation();

    let req = r#"{"op":"open-settings"}"#;
    Views::handle(&mut plugin, "mybatis-transql", ViewEvent::Message(req.to_string()), &ctx).unwrap();

    // 应打开设置并定位到插件的设置节点（None = 插件节点本身），顺序一致
    let opened = mock.opened_settings();
    assert_eq!(opened, vec![None::<String>], "settings should open at the plugin node");
}

#[test]
fn unknown_command_reports_not_found() {
    let mock = MockHost::install().with_capabilities(&[]);
    let mut plugin = Main::default();
    let ctx = mock.invocation();
    let err = plugin.run_command("no-such", &ctx, None).unwrap_err();
    assert!(matches!(err, Error::NotFound(_)), "{err:?}");
}

#[test]
fn goto_op_selects_and_reveals_source_range() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor("/project/UserService.java", "java", &wrapper_source(), &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    // payload 携带位置信息与来源路径
    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"rootPos\""), "show: {show}");
    assert!(show.contains("\"paramPos\""), "show: {show}");
    assert!(show.contains("\"srcPath\":\"/project/UserService.java\""), "show: {show}");

    // 页面 goto 消息 → 编辑器选区 + 揭示
    let req = r#"{"op":"goto","line":1,"col":8,"len":22,"path":"/project/UserService.java"}"#;
    Views::handle(&mut plugin, "mybatis-transql", ViewEvent::Message(req.to_string()), &ctx).unwrap();
    let ranges = mock.revealed_ranges();
    assert!(!ranges.is_empty(), "reveal should be called");
    assert_eq!(ranges[0].start.line, 1);
    assert_eq!(ranges[0].start.character, 8);
    assert_eq!(ranges[0].end.character, 30);
}

#[test]
fn preview_xml_payload_has_stmt_pos_and_path() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let xml = r#"<mapper namespace="com.x.UserMapper">
        <sql id="cols">id, name</sql>
        <select id="listUser">SELECT <include refid="cols"/> FROM user</select>
    </mapper>"#;
    mock.open_editor("/project/UserMapper.xml", "xml", xml, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-xml", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"srcPath\":\"/project/UserMapper.xml\""), "show: {show}");
    assert!(show.contains("\"pos\":[2,16,13]"), "语句定位到第 3 行 id 属性处：{show}");
}

#[test]
fn cross_file_include_resolves_from_project() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let external = r#"<mapper namespace="com.x.CommonMapper">
        <sql id="commonCols">id, name, dept_id</sql>
    </mapper>"#;
    mock.add_file("/project/mapper/CommonMapper.xml", external);
    let xml = r#"<mapper namespace="com.x.UserMapper">
        <select id="listUser">SELECT <include refid="com.x.CommonMapper.commonCols"/> FROM user</select>
    </mapper>"#;
    mock.open_editor("/project/UserMapper.xml", "xml", xml, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-xml", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("id, name, dept_id"), "跨文件 include 片段应展开：{show}");
}

#[test]
fn preview_annotation_command_shows_script_sql() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let java = r#"
public interface UserMapper {
    @Select({
        "<script>",
        "SELECT * FROM user",
        "<where>",
        "<if test='name != null'>",
        "AND name = #{name}",
        "</if>",
        "</where>",
        "</script>"
    })
    List<User> listUser(@Param("name") String name);
}
"#;
    mock.open_editor("/project/UserMapper.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    let result = plugin.run_command("preview-annotation", &ctx, None).unwrap();
    assert!(result.is_some(), "应报告解析条数");

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"tab\":\"xml\""), "注解走 XML 页签：{show}");
    assert!(show.contains("listUser"), "语句列表含方法名：{show}");
    assert!(show.contains("SELECT * FROM user WHERE name = ?"), "渲染注解 SQL：{show}");
}

#[test]
fn preview_annotation_command_with_chinese_comment() {
    // 维护者复现（PR #447 评审）：注解上方中文注释曾使 preview-annotation
    // 在多字节边界 panic；两命令入口同源，此处覆盖 preview 侧。
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let java = "package demo;\npublic interface UserMapper {\n // 中文\n    @Select(\"SELECT id FROM users\")\n    java.util.List<User> find();\n}\n";
    mock.open_editor("/project/UserMapper.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    let result = plugin.run_command("preview-annotation", &ctx, None).unwrap();
    assert!(result.is_some(), "中文注释下仍应解析注解条数");

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("find"), "方法名正常提取：{show}");
    assert!(show.contains("SELECT id FROM users"), "渲染注解 SQL：{show}");
}

#[test]
fn run_checks_command_with_chinese_comment_java() {
    // 中文注释 Java 跑检查命令不 panic 且正常产出（run-checks 侧 Unicode 覆盖）。
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let java = "package demo;\npublic interface UserMapper {\n // 中文注释\n    @Select(\"SELECT id FROM users WHERE name = '${name}'\")\n    java.util.List<User> find();\n}\n";
    mock.open_editor("/project/UserMapper.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("run-checks", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"tab\":\"checks\""), "检查页签正常打开：{show}");
    assert!(show.contains("injection"), "识别 ${{}} 注入点：{show}");
}

#[test]
fn run_checks_reports_eq_null_and_dollar() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let java = r#"
QueryWrapper<User> w = new QueryWrapper<User>();
w.eq("status", null);
w.apply("name = '${name}'");
userMapper.selectList(w);
"#;
    mock.open_editor("/project/UserService.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("run-checks", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"tab\":\"checks\""), "切到检查页签：{show}");
    assert!(show.contains("\"severity\":\"danger\""), "eq(null) 为高风险：{show}");
    assert!(show.contains("status"), "消息含列名：{show}");
    assert!(show.contains("isNull"), "修复建议含 isNull：{show}");
    assert!(show.contains("injection"), "apply() 的 ${{}} 注入提示：{show}");
    assert!(show.contains("isNull"), "修复建议含 isNull：{show}");
}

#[test]
fn run_checks_xml_bare_update_and_numeric_test() {
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    // UserQuery.java：status 为 Integer（规则 4 类型锚点）
    mock.add_file(
        "/project/UserQuery.java",
        "public class UserQuery {\n    private Integer status;\n    private String name;\n}\n",
    );
    let xml = r#"<mapper namespace="com.x.UserMapper">
        <select id="list" parameterType="com.x.UserQuery">SELECT * FROM user
            <where><if test="status != null and status != ''">AND status = #{status}</if></where>
        </select>
        <update id="wipe">UPDATE user SET deleted = 1</update>
    </mapper>"#;
    mock.open_editor("/project/UserMapper.xml", "xml", xml, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("run-checks", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("user"), "裸 UPDATE 消息含表名：{show}");
    // 规则 3 + 规则 4 均命中（severity：danger（裸 UPDATE）与 warn（数字 != ''））
    assert!(show.contains("WHERE"), "裸 UPDATE 修复建议：{show}");
    assert!(show.contains("status"), "规则 4 消息含属性：{show}");
    assert!(show.contains("Integer"), "规则 4 消息含类型：{show}");
}

#[test]
fn xml_stmt_buttons_carry_mapper_java_positions() {
    // 平铺语句按钮的「跳转 Java」图标：namespace 尾段定位 Mapper.java，方法行号随 payload 下发
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/mapper/RefundApplyMapper.java",
        concat!(
            "package com.x.mapper;\n",
            "public interface RefundApplyMapper {\n",
            "    int selectRefundApply(Long id);\n",
            "    int updateContinueLog(List<Bo> bos);\n",
            "}\n",
        ),
    );
    let xml = r#"<mapper namespace="com.x.mapper.RefundApplyMapper">
        <select id="selectRefundApply">SELECT * FROM refund_apply WHERE id = #{id}</select>
        <update id="updateContinueLog">UPDATE refund_apply SET state = 1</update>
    </mapper>"#;
    mock.open_editor("/project/RefundApplyMapper.xml", "xml", xml, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-xml", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("mapperPos"), "payload 应含 mapperPos：{show}");
    assert!(show.contains("RefundApplyMapper.java"), "含 Java 路径：{show}");
    // 方法行号（0-based）：selectRefundApply = 2、updateContinueLog = 3
    assert!(show.contains("\"line\":2") || show.contains("\"line\":3"), "方法行号：{show}");
}

#[test]
fn gutter_line_markers_between_xml_and_mapper_java() {
    // 行号槽图标（gutter）：XML 语句行 → Java 接口方法、Java 方法行 → XML 语句行。
    // 真实工程形态：接口 extends BaseMapper<T>、XML 文件名与接口名不同（search_text 兜底）。
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/mapper/RefundApplyMapper.java",
        concat!(
            "package com.x.mapper;\n",
            "\n",
            "@Mapper\n",
            "public interface RefundApplyMapper extends BaseMapper<RefundApply> {\n",
            "    int selectRefundApply(Long id);\n",
            "}\n",
        ),
    );
    // XML 命名与接口不同（refund-apply.xml）：文件名 glob 失败 → search_text 按 namespace 命中
    let xml = "<mapper namespace=\"com.x.mapper.RefundApplyMapper\">\n  <select id=\"selectRefundApply\">SELECT * FROM refund_apply WHERE id = #{id}</select>\n</mapper>";
    mock.add_file("/project/resources/mapper/refund-apply.xml", xml);

    use openidea_plugin::providers::Providers;
    use openidea_plugin::{Location, Position, Range, TextMatch, TextSearch};
    use mybatis_transql::Main;

    // MockHost 的 search_text 需注入（真实 IDE 宿主为全库搜索）：命中 namespace 的 XML 文件
    let search_hit_path = "/project/resources/mapper/refund-apply.xml".to_string();
    mock.on_search(move |q, _limit| {
        let mut ts = TextSearch::default();
        if q.pattern.contains("RefundApplyMapper") {
            let at = Position { line: 0, character: 0 };
            ts.matches.push(TextMatch {
                location: Location { path: search_hit_path.clone(), range: Range { start: at, end: at } },
                line: "namespace".into(),
            });
        }
        Ok(ts)
    });

    // XML 侧 → Java
    mock.open_editor("/project/resources/mapper/refund-apply.xml", "xml", xml, &[]);
    let mut plugin = Main::default();
    let doc = mock.provider_document().expect("editor document");
    let markers = plugin.line_markers(&doc);
    assert_eq!(markers.len(), 1, "XML 语句行应有且仅有一个槽图标");
    let m = &markers[0];
    assert_eq!(m.line, 1, "selectRefundApply 在第 2 行（0-based 1）：{m:?}");
    assert_eq!(m.icon.as_deref(), Some("icons/marker-mybatis.svg"), "自定义 MyBatis 鸟标图标");
    assert_eq!(m.target.as_ref().unwrap().path, "/project/mapper/RefundApplyMapper.java");
    assert_eq!(m.target.as_ref().unwrap().range.start.line, 4, "Java 方法行（extends 形态，0-based 4）");

    // Java 侧 → XML：接口名剥 extends/泛型/同行注解，XML 经 search_text 定位
    mock.open_editor(
        "/project/mapper/RefundApplyMapper.java",
        "java",
        concat!(
            "package com.x.mapper;\n",
            "\n",
            "@Mapper\n",
            "public interface RefundApplyMapper extends BaseMapper<RefundApply> {\n",
            "    int selectRefundApply(Long id);\n",
            "}\n",
        ),
        &[],
    );
    let mut plugin2 = Main::default();
    let doc2 = mock.provider_document().expect("java document");
    let markers2 = plugin2.line_markers(&doc2);
    assert_eq!(markers2.len(), 1, "Java 方法行应有槽图标（extends 形态 + 不同名 XML）");
    let m2 = &markers2[0];
    assert_eq!(m2.line, 4, "接口方法行（0-based 4）");
    assert_eq!(m2.icon.as_deref(), Some("icons/marker-mybatis.svg"), "自定义 MyBatis 鸟标图标（Java 侧）");
    assert_eq!(m2.target.as_ref().unwrap().path, "/project/resources/mapper/refund-apply.xml");
    assert_eq!(m2.target.as_ref().unwrap().range.start.line, 1, "XML 语句行（0-based 1）");
}

#[test]
fn table_id_primary_key_suppresses_index_ddl() {
    // 现场场景：execPlanId 是 @TableId（"exec_plan_id"）→ 主键等值已走聚簇索引，
    // 不应产出实体上的普通索引 DDL / 唯一索引核实，而应给主键命中说明。
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/NurseContinueChargeLog.java",
        concat!(
            "public class NurseContinueChargeLog {\n",
            "    @TableId\n",
            "    private String execPlanId;\n",
            "    private String patInHosId;\n",
            "    private Integer chargeStatus;\n",
            "}\n",
        ),
    );
    let java = "new LambdaQueryWrapper<NurseContinueChargeLog>().eq(NurseContinueChargeLog::getExecPlanId, planId)";
    mock.open_editor("/project/NurseService.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("WHERE exec_plan_id = ?"), "渲染 SQL：{show}");
    assert!(show.contains("primary_key_hit"), "主键命中提示：{show}");
    assert!(!show.contains("CREATE INDEX"), "不应再给普通索引 DDL：{show}");
    assert!(!show.contains("CREATE UNIQUE INDEX"), "不应再给唯一索引核实：{show}");
}

#[test]
fn if_guarded_group_by_rendered_not_dropped() {
    // 用户现场（0.3.1 报警）：if 守卫内的 groupBy 曾被"无开关槽位"整体丢弃。
    // 0.3.2 起 GROUP BY 挂守卫开关并入渲染；payload 无"未并入渲染"留痕。
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/UpmsRoleVsMenu.java",
        concat!(
            "public class UpmsRoleVsMenu {\n",
            "    private Long roleId;\n",
            "    private Integer invalidFlag;\n",
            "    private String listedSystemId;\n",
            "    private String hospitalId;\n",
            "}\n",
        ),
    );
    let java = r#"if (CollUtil.isNotEmpty(listedSystemIds)) {
    LambdaQueryWrapper<UpmsRoleVsMenu> lqwUrm = Wrappers.lambdaQuery(UpmsRoleVsMenu.class);
    lqwUrm.select(UpmsRoleVsMenu::getRoleId);
    lqwUrm.eq(UpmsRoleVsMenu::getInvalidFlag, ManageConstant.ZERO_INT);
    lqwUrm.in(UpmsRoleVsMenu::getListedSystemId, listedSystemIds);
    lqwUrm.in(UpmsRoleVsMenu::getHospitalId, List.of(bo.getHospitalId(), "-1"));
    lqwUrm.groupBy(UpmsRoleVsMenu::getRoleId);
    roleVsMenuMapper.selectObjs(lqwUrm, roleId -> roleId.toString());
}"#;
    mock.open_editor("/project/RoleMenuService.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("SELECT role_id"), "只查分组列：{show}");
    assert!(show.contains("GROUP BY role_id"), "守卫内 groupBy 必须并入渲染：{show}");
    assert!(show.contains("FROM upms_role_vs_menu"), "表名推断：{show}");
    assert!(show.contains("invalid_flag = ?"), "守卫内 eq 并入：{show}");
    assert!(show.contains("listed_system_id IN"), "守卫内 in 并入：{show}");
    assert!(show.contains("hospital_id IN"), "守卫内第二个 in 并入：{show}");
    assert!(!show.contains("未并入渲染"), "不得再留警告：{show}");
    // 开关槽位：groupBy 的守卫开关出现在 toggles（默认启用）
    assert!(show.contains("CollUtil.isNotEmpty"), "开关来源为 if 条件：{show}");
}

#[test]
fn index_advice_in_wrapper_payload() {
    // 0.3.0：Wrapper 预览的 index 字段 —— 组合索引 DDL、方言徽章、隐式转换提示
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/UpmsPatVsInsurance.java",
        concat!(
            "public class UpmsPatVsInsurance {\n",
            "    private static final long serialVersionUID = 1L;\n",
            "    private Long patId;\n",
            "    private String patInHosId;\n",
            "    private String insuranceTypeName;\n",
            "}\n",
        ),
    );
    let java = concat!(
        "LambdaQueryWrapper<UpmsPatVsInsurance> lqw = Wrappers.lambdaQuery();\n",
        "lqw.eq(UpmsPatVsInsurance::getPatId, bo.getPatId());\n",
        "lqw.eq(UpmsPatVsInsurance::getPatInHosId, bo.getPatInHosId());\n",
        "lqw.like(UpmsPatVsInsurance::getInsuranceTypeName, bo.getInsuranceTypeName());\n",
        "userMapper.selectList(lqw);\n",
    );
    mock.open_editor("/project/Service.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"index\""), "payload 应含 index 字段：{show}");
    assert!(show.contains("composite_index"), "组合索引建议：{show}");
    assert!(
        show.contains("CREATE INDEX idx_upms_pat_vs_insurance_pat_id_pat_in_hos_id ON upms_pat_vs_insurance (pat_id, pat_in_hos_id)"),
        "组合索引 DDL：{show}"
    );
    assert!(show.contains("\"dialect\":\"MySQL\""), "默认方言 MySQL：{show}");
    // like 为右侧通配（likeRight? 不——like 是 %x% 双侧） → 左/双侧通配提示
    assert!(show.contains("like_wildcard"), "通配 LIKE 提示：{show}");
}

#[test]
fn index_advice_implicit_cast_with_entity_type_evidence() {
    // 实体列 String + Wrapper 等值整数字面量 → 隐式转换提示（类型证据端到端）
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/SysDept.java",
        "public class SysDept {\n    private String deptLevel;\n    private String name;\n}\n",
    );
    let java = concat!(
        "new LambdaQueryWrapper<SysDept>().eq(SysDept::getDeptLevel, 2)\n",
    );
    mock.open_editor("/project/DeptService.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("dept_level = 2"), "渲染 SQL：{show}");
    assert!(show.contains("implicit_cast"), "字符串列比数字应有隐式转换提示：{show}");
}

#[test]
fn set_lang_rebuilds_index_advice_text() {
    // 会话内中/EN 切换：索引建议正文随语言重建（此前只翻前端徽章，正文停留在旧语言）
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let java = "new LambdaQueryWrapper<User>().eq(User::getName, name).like(User::getRemark, kw)";
    mock.open_editor("/project/UserService.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    use openidea_plugin::views::{ViewEvent, Views};
    Views::handle(
        &mut plugin,
        "mybatis-transql",
        ViewEvent::Message(r#"{"op":"set-lang","lang":"en"}"#.to_string()),
        &ctx,
    )
    .unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"lang\":\"en\""), "语言切换为英文：{show}");
    // 查询形态：eq(name) 单列等值 + like（不进组合索引）→ 单列索引措辞
    assert!(show.contains("Single-column index"), "英文单列索引标题：{show}");
    assert!(show.contains("index range scan"), "英文单列正文：{show}");

    // 切回中文
    Views::handle(
        &mut plugin,
        "mybatis-transql",
        ViewEvent::Message(r#"{"op":"set-lang","lang":"zh"}"#.to_string()),
        &ctx,
    )
    .unwrap();
    let show_zh = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show_zh.contains("\"lang\":\"zh\""), "语言切回中文：{show_zh}");
    assert!(show_zh.contains("单列索引"), "中文建议标题：{show_zh}");
    assert!(show_zh.contains("索引范围扫描"), "中文单列正文：{show_zh}");
}

#[test]
fn browser_lang_report_gives_chinese_panel_on_english_ide() {
    // 用户场景：OpenIDEA 英文界面（host::locale = "en"，MockHost 默认即 en）+ 中文 Windows
    // （浏览器 navigator.language = zh-CN）。此前 auto 跟随 IDE → 面板默认英文，
    // 需手动点中/EN 切换；修复后面板挂载即上报浏览器语言，首个 show 就是中文。
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    // IDE 语言显式英文（还原真实环境）
    mock.set_locale("en");
    let java = "new LambdaQueryWrapper<User>().eq(User::getName, name)";
    mock.open_editor("/project/UserService.java", "java", java, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();
    // 此时尚无浏览器上报（IDE 英文）→ 英文面板（旧行为，铺垫对照）
    let first = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(first.contains("\"lang\":\"en\""), "IDE 英文且未上报浏览器语言 → 英文：{first}");

    // webview 挂载上报浏览器语言（中文系统 → zh-CN）
    use openidea_plugin::views::{ViewEvent, Views};
    Views::handle(
        &mut plugin,
        "mybatis-transql",
        ViewEvent::Message(r#"{"op":"lang-report","lang":"zh-CN"}"#.to_string()),
        &ctx,
    )
    .unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("\"lang\":\"zh\""), "浏览器上报 zh-CN → 面板切中文（自动，无需手动）：{show}");
    assert!(show.contains("WHERE name = ?"), "数据随语言重建完整下发：{show}");

    // 后续渲染（如 wrapper-render）保持中文
    Views::handle(
        &mut plugin,
        "mybatis-transql",
        ViewEvent::Message(r#"{"op":"wrapper-render","selected":0}"#.to_string()),
        &ctx,
    )
    .unwrap();
    let after = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(after.contains("\"lang\":\"zh\""), "语言状态保持中文：{after}");
}

#[test]
fn index_advice_in_xml_payload() {
    // 0.3.0：XML 预览的 current.index —— 组合索引 + ORDER BY 追加
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    let xml = r#"<mapper namespace="com.x.OrderMapper">
        <select id="listRecent">SELECT * FROM t_order
            <where>
                <if test="corpId != null">AND corp_id = #{corpId}</if>
                <if test="status != null">AND status = #{status}</if>
            </where>
            ORDER BY create_time DESC
        </select>
    </mapper>"#;
    mock.open_editor("/project/OrderMapper.xml", "xml", xml, &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-xml", &ctx, None).unwrap();

    let show = mock
        .view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap();
    assert!(show.contains("composite_index"), "组合索引建议：{show}");
    assert!(
        show.contains("CREATE INDEX idx_t_order_corp_id_status_create_time ON t_order (corp_id, status, create_time)"),
        "ORDER BY 列追加进 DDL：{show}"
    );
}

// -----------------------------------------------------------------------
// view-visible：面板可见时自动感测焦点编辑器（0.3.0）
// -----------------------------------------------------------------------

fn mapper_xml_two_stmts() -> String {
    r#"<mapper namespace="com.x.RefundApplyMapper">
        <select id="selectRefundApply">SELECT id, amount FROM refund_apply WHERE corp_id = #{corp}</select>
        <select id="listPending">SELECT id FROM refund_apply WHERE status = #{status}</select>
    </mapper>"#
        .to_string()
}

fn views_handle(plugin: &mut Main, req: &str, ctx: &openidea_plugin::Invocation) {
    Views::handle(plugin, "mybatis-transql", ViewEvent::Message(req.to_string()), ctx).unwrap();
}

fn last_show(mock: &MockHost) -> String {
    mock.view_messages()
        .iter()
        .rev()
        .find(|(v, _)| v == "mybatis-transql")
        .map(|(_, m)| m.clone())
        .unwrap()
}

#[test]
fn view_visible_auto_senses_focused_mapper_xml() {
    // 用户场景：打开 Mapper XML → 点状态栏 SQL 打开面板 → webview 挂载上报
    // view-visible → 不跑任何命令，XML 页签已自动填充（IDE 面包屑都知道文件了，面板不该空）
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor("/project/RefundApplyMapper.xml", "xml", &mapper_xml_two_stmts(), &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    views_handle(&mut plugin, r#"{"op":"view-visible"}"#, &ctx);

    let show = last_show(&mock);
    assert!(show.contains("\"tab\":\"xml\""), "空面板随焦点切到 xml 页签：{show}");
    assert!(show.contains("selectRefundApply"), "语句平铺按钮已下发：{show}");
    assert!(show.contains("corp_id = ?"), "默认选中首条语句并渲染：{show}");
    assert!(show.contains("listPending"), "全部语句可见：{show}");
}

#[test]
fn view_visible_skips_unchanged_xml_and_keeps_selection() {
    // 同文件同内容：切回面板不重复解析（选中语句保持在用户上次浏览的那条）
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor("/project/RefundApplyMapper.xml", "xml", &mapper_xml_two_stmts(), &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    views_handle(&mut plugin, r#"{"op":"view-visible"}"#, &ctx);
    // 用户切到第二条语句
    views_handle(&mut plugin, r#"{"op":"xml-render","stmtId":"com.x.RefundApplyMapper.listPending"}"#, &ctx);

    // 再来一次 view-visible（同文件同内容）→ 跳过解析，选中仍是 listPending
    // （若误重解析，选中会被重置回首条 selectRefundApply）
    views_handle(&mut plugin, r#"{"op":"view-visible"}"#, &ctx);
    let show = last_show(&mock);
    assert!(show.contains("\"selectedId\":\"com.x.RefundApplyMapper.listPending\""), "同内容跳过、选中保持：{show}");
}

#[test]
fn view_visible_re_parses_when_xml_content_changes() {
    // 内容变化（同一路径重新聚焦为不同文本）→ 重解析并重置选中首条
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor("/project/RefundApplyMapper.xml", "xml", &mapper_xml_two_stmts(), &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    views_handle(&mut plugin, r#"{"op":"view-visible"}"#, &ctx);
    views_handle(&mut plugin, r#"{"op":"xml-render","stmtId":"com.x.RefundApplyMapper.listPending"}"#, &ctx);

    // 编辑器内容更新（新增一条语句）
    let updated = r#"<mapper namespace="com.x.RefundApplyMapper">
        <select id="selectRefundApply">SELECT id, amount FROM refund_apply WHERE corp_id = #{corp}</select>
        <select id="listPending">SELECT id FROM refund_apply WHERE status = #{status}</select>
        <select id="byRefundNo">SELECT id FROM refund_apply WHERE refund_no = #{no}</select>
    </mapper>"#;
    mock.open_editor("/project/RefundApplyMapper.xml", "xml", updated, &[]);
    views_handle(&mut plugin, r#"{"op":"view-visible"}"#, &ctx);

    let show = last_show(&mock);
    assert!(show.contains("byRefundNo"), "新语句可见（内容变化触发重解析）：{show}");
    assert!(
        show.contains("\"selectedId\":\"com.x.RefundApplyMapper.selectRefundApply\""),
        "重解析后重置选中首条：{show}"
    );
}

#[test]
fn view_visible_ignores_non_xml_focus_and_keeps_state() {
    // 焦点是 Java 文件：只感测 XML（Java Wrapper 解析重，保持命令/快捷键触发），
    // 面板保持当前状态（不切 tab、不动数据）
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor("/project/UserService.java", "java", &wrapper_source(), &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    views_handle(&mut plugin, r#"{"op":"view-visible"}"#, &ctx);

    let show = last_show(&mock);
    assert!(show.contains("\"tab\":\"wrapper\""), "非 XML 焦点不切页签：{show}");
    assert!(show.contains("empty"), "面板保持空态（未自动跑 Wrapper 解析）：{show}");
}

#[test]
fn view_visible_after_wrapper_keeps_wrapper_tab() {
    // 用户已跑过 preview-wrapper（面板有数据）→ 切到 XML 文件再回到面板：
    // XML 数据静默更新但不抢焦点（wrapper 页签仍在）
    let mock = MockHost::install().with_capabilities(&["editor.read", "project.read", "storage"]);
    mock.set_project_root(Some("/project"));
    mock.open_editor("/project/UserService.java", "java", &wrapper_source(), &[]);

    let mut plugin = Main::default();
    let ctx = mock.invocation();
    plugin.run_command("preview-wrapper", &ctx, None).unwrap();

    // 焦点切到 Mapper XML（另一文件）
    mock.open_editor("/project/RefundApplyMapper.xml", "xml", &mapper_xml_two_stmts(), &[]);
    views_handle(&mut plugin, r#"{"op":"view-visible"}"#, &ctx);

    let show = last_show(&mock);
    assert!(show.contains("\"tab\":\"wrapper\""), "有数据的页签不被抢占：{show}");
    // XML 页签数据已在背后更新：手动切过去能看到
    views_handle(&mut plugin, r#"{"op":"switch-tab","tab":"xml"}"#, &ctx);
    let xml_show = last_show(&mock);
    assert!(xml_show.contains("selectRefundApply"), "XML 数据已静默填充：{xml_show}");
}
