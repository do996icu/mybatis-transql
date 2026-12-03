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
