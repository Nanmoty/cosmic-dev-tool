# cosmic-dev-tool 使用文档

金蝶云苍穹开发辅助工具（Windows x64 命令行）。

覆盖能力：环境配置与验证、工作区绑定、远程/本地元数据获取（统一 JSON 文档）、
只读 SQL 查询与预置查询、Lib（JAR）索引检索与源码获取（sources.jar / CFR 反编译）、
Monitor Eye 日志登录、查询与结构化分析。

> **平台限制**：仅支持 Windows 10/11 x64。不提供 Linux/macOS 支持。

---

## 1. 运行要求

| 项目 | 要求 |
|---|---|
| 操作系统 | Windows 10/11 x64 |
| 网络 | 可访问目标苍穹环境（`/ierp` 域名） |
| Java（可选） | 需反编译（CFR）时要求 `java` 可用；仅 `lib find` / sources.jar 不需要 |
| CFR（可选） | 已内嵌于 `cosmic-dev-tool.exe`（CFR 0.152）；也可在 `config.json` 用 `cfrJar` 指向外部 CFR 覆盖 |

`lib source` 在无缓存且无 sources.jar 时会把内置 CFR 解压到临时目录执行反编译；
未配置 `cfrJar` 时不需要单独分发 `cfr.jar`。不配置外部 `cfrJar` 且 `javaPath`
不可用时，该步骤返回 `DECOMPILER_UNAVAILABLE`，其余功能不受影响。

---

## 2. 安装与目录结构

发布包仅包含以下文件：

```
cosmic-dev-tool/
├── cosmic-dev-tool.exe
├── cosmic-dev-tool使用文档.md
├── LICENSE
└── THIRD-PARTY-NOTICES.md
```

- `config/` 不随发布包分发，由 `cosmic-dev-tool env init` 在工具目录生成；
  也可从源码仓库复制对应的 `*.example.json` 模板并填写实际值。
- `db/` 不随发布包分发，由 `cosmic-dev-tool lib init` 按环境创建 `db/{env_id}-lib.db`。

首次使用时执行初始化生成配置并填写：

```powershell
cosmic-dev-tool env init
```

以下命令示例使用 `cosmic-dev-tool` 表示 `.\cosmic-dev-tool.exe`；若工具目录已加入 PATH 可直接写 `cosmic-dev-tool`。

**工具目录解析顺序**：环境变量 `COSMIC_HOME` → 从 `cosmic-dev-tool.exe` 所在目录向上
查找含 `config/config.json` 的目录 → 可执行文件目录。

运行期会在工具目录下自动创建（已在 .gitignore 中忽略）：

| 路径 | 用途 |
|---|---|
| `config/` | 全局与环境配置（由 `env init` 生成） |
| `logs/cosmic.log` | 日志（10MB 轮转，保留 5 份） |
| `db/{env_id}-lib.db` | Lib 索引 SQLite 数据库（按环境隔离，由 `lib init` 生成） |
| `db/monitor-session-{env_id}-{userHash}.json` | Monitor Eye 会话缓存（按环境与用户隔离，30 分钟 TTL） |
| `db/monitor-captcha-{env_id}.jpg` | 服务端启用验证码时保存的验证码图片（可用 `--captcha-image` 覆盖） |

---

## 3. 配置

三份 JSON 相互独立，均为标准 JSON（不支持注释），UTF-8 编码。

### 3.1 `config/config.json`（全局）

```json
{
  "user": "登录用户",
  "appId": "demo_app",
  "appSecret": "应用密钥",
  "tokenExpireSeconds": 7200,
  "defaultEnv": "demo_uat",
  "threads": 0,
  "httpTimeoutSeconds": 60,
  "javaPath": "java",
  "maxNestedJarDepth": 3
}
```

| 字段 | 必填 | 说明 |
|---|---|---|
| `user` | 是 | 登录用户名；可被环境级覆盖 |
| `appId` | 是 | 应用 id；可被环境级覆盖 |
| `appSecret` | 是 | 应用密钥；可被环境级覆盖 |
| `tokenExpireSeconds` | 否 | 本地 token 有效期（默认 7200），实际取与服务端 `expire_time` 的较小值 |
| `defaultEnv` | 否 | 默认环境 id |
| `threads` | 否 | Lib 扫描线程数；`0` = 自动（1~8） |
| `httpTimeoutSeconds` | 否 | HTTP 超时（默认 60 秒） |
| `javaPath` | 否 | java 可执行文件（默认 `java`，可用绝对路径） |
| `cfrJar` | 否 | 外部 CFR jar 路径（相对工具目录或绝对路径）；未配置时使用内置 CFR 0.152 |
| `maxNestedJarDepth` | 否 | 嵌套 jar 最大层数（默认 3） |

### 3.2 `config/environments.json`（环境列表）

```json
[
  {
    "id": "demo_uat",
    "name": "示例UAT",
    "domain": "https://cosmic-uat.example.com/ierp",
    "sql_api_url": "/kapi/v2/demo/demo_devportal_ext/AI-Tool",
    "tenantid": "demo-ierp",
    "accountId": "<accountId>",
    "monitor_user": "<Monitor Eye 登录用户>",
    "monitor_password": "<Monitor Eye 登录密码>",
    "lib_dir": "D:/Kingdee/Projects/demo/mservice-cosmic/lib"
  }
]
```

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 环境唯一标识 |
| `name` | 是 | 环境显示名 |
| `domain` | 是 | 苍穹地址，必须包含 `/ierp`（HTTP 会给出不安全警告） |
| `sql_api_url` | 否 | SQL API 路径；缺省时 `sql` 命令不可执行，`env test` 跳过 SQL 验证 |
| `user` / `appId` / `appSecret` | 否 | 环境级覆盖全局凭据 |
| `tenantid` | 是 | 租户 id |
| `accountId` | 是 | 账套 id |
| `monitor_user` | 否 | Monitor Eye 登录用户；仅 `monitor` 命令需要，与苍穹应用 `user` 相互独立 |
| `monitor_password` | 否 | Monitor Eye 登录密码；仅 `monitor` 命令需要，`env list`/`env show` 默认隐藏 |
| `lib_dir` | 否 | JAR 根目录（绝对路径，支持 `/` 分隔） |

Monitor Eye 服务地址由 `domain` 自动拼接 `/monitor/eye`；`domain` 已包含该后缀时不会重复拼接。
`monitor` 命令只读取环境中的 Monitor Eye 字段，不要求配置苍穹应用 `appSecret`。

### 3.3 `config/workspaces-registry.json`（可选）

环境 ↔ 本地项目工作区绑定，用于 `lib source` 的"项目源码优先"检索：

```json
[
  { "id": "demo_uat", "path": "D:/Kingdee/Projects/demo/mservice-cosmic" }
]
```

### 3.4 环境选择优先级

以下顺序解析当前环境（多候选可用 `--env` 显式指定）：

1. `--env <id>` 参数
2. 环境变量 `COSMIC_ENV`
3. 工作区（`--workspace` / `COSMIC_WORKSPACE`）在注册表中的反查
4. `config.json` 的 `defaultEnv`
5. 配置中唯一的环境

仍无法确定时返回 `ENV_NOT_SELECTED`，不会静默选择第一个环境。

工作区路径解析顺序：`--workspace` → `COSMIC_WORKSPACE` → 当前环境的注册表条目；
均未命中时视为无工作区（不再从当前目录向上查找固定目录名）。

### 3.5 环境变量一览

| 变量 | 作用 |
|---|---|
| `COSMIC_HOME` | 覆盖工具目录 |
| `COSMIC_CONFIG` | 覆盖 `config.json` 路径 |
| `COSMIC_ENV` | 指定环境 id |
| `COSMIC_WORKSPACE` | 指定工作区路径 |
| `COSMIC_APP_SECRET` | `env add` 未传密钥参数时提供应用密钥 |
| `COSMIC_MONITOR_PASSWORD` | `env add` 未传密码参数时提供 Monitor Eye 密码 |
| `COSMIC_LOG_LEVEL` | 日志级别（`error`/`warn`/`info`/`debug`） |

---

## 4. 输出协议

### 4.1 stdout：单个 JSON 信封

成功：

```json
{
  "success": true,
  "data": { },
  "error": null,
  "execution": {
    "command": "env.test",
    "requestId": "01J...",
    "durationMs": 123,
    "toolVersion": "0.3.0",
    "env": "demo_uat"
  }
}
```

失败：

```json
{
  "success": false,
  "data": {},
  "error": {
    "code": "SQL_REJECTED",
    "message": "Only SELECT statements are allowed.",
    "details": { "reason": "DML_KEYWORD", "keyword": "UPDATE", "position": 0 },
    "hint": "Remove the write statement or use --dry-run to validate."
  },
  "execution": {
    "command": "sql.query",
    "requestId": "01J...",
    "durationMs": 3,
    "toolVersion": "0.3.0",
    "env": null
  }
}
```

字段约定：

| 字段 | 说明 |
|---|---|
| `success` | 是否成功 |
| `data` | 业务数据；失败时固定为 `{}` |
| `error` | 成功时 `null`；失败时 `{code,message,details,hint}`，`details` 无内容时为 `{}`，`hint` 无建议时为空串 |
| `execution.command` | 命令标识，如 `metadata.form`、`lib.find` |
| `execution.requestId` | 请求唯一标识（ULID），用于日志关联 |
| `execution.durationMs` | 本次命令总耗时 |
| `execution.toolVersion` | 工具版本 |
| `execution.env` | 实际使用的环境 id；不涉及环境时为 `null` |

**唯一例外**：`metadata form|entity|local --format xml` 且**未指定** `--output`
时，stdout 直接输出原始 XML 字节（失败仍为 JSON 信封）。

### 4.2 stderr：进度与警告（NDJSON）

```json
{"type":"progress","stage":"lib.scan","current":32,"total":128,"jar":"demo-api.jar"}
{"type":"warning","code":"JAR_CORRUPT","message":"...","path":"..."}
```

`--quiet` / `--no-progress` 抑制 progress；`--verbose` 增加 debug 行。
stderr 不输出源码、SQL 结果行与 token。

部分成功（如 `lib init` 跳过损坏 jar）通过 stderr 输出 `PARTIAL_SUCCESS` 告警，
进程退出码为 8，stdout 信封仍为成功。

### 4.3 `--output`

`--output <path>` 为全局参数：

- JSON 类命令：把完整成功信封写入文件，同时 stdout 仍打印信封；
  加 `--output-summary` 时 stdout 只打印文件摘要
  `{"output":"...","bytes":N,"format":"json"}`，避免Agent重复读取大文档
- `--format xml`：把 XML 内容写入文件，stdout 打印
  `{"output":"...","bytes":N,"format":"xml"}` 摘要
- 失败时：错误信封同样写入 `--output` 文件，stdout 仍打印信封并返回对应退出码

### 4.4 退出码

| 码 | 含义 |
|---|---|
| `0` | 成功 |
| `1` | 未分类内部错误/panic |
| `2` | 参数错误/格式冲突/规划命令未实现 |
| `3` | 配置缺失/环境未初始化/鉴权配置错误 |
| `4` | 网络/HTTP/API 错误 |
| `5` | 响应/文件/数据库解析错误 |
| `6` | 资源不存在（元数据/类/本地文件） |
| `7` | 安全守卫拒绝（SQL 非只读/占位符/`SELECT *`，含服务端 KSQL 拒绝） |
| `8` | 部分成功（部分 jar 损坏被跳过，结果仍返回） |
| `9` | 超时/取消（HTTP 超时归 4；CFR 进程超时归 9） |
| `130` | Ctrl-C |

---

## 5. 命令参考

全局参数（所有子命令可用）：

```
--env <id>       指定环境
--workspace <p>  指定工作区
--output <p>         输出到文件
--output-summary     JSON 写入 --output 时 stdout 仅打印文件摘要
--config <p>         指定 config.json
--verbose        debug 日志到 stderr
--quiet          不输出进度
--no-progress    不输出进度（CI）
```

### 5.1 `env`：环境管理

#### `env init` — 初始化配置文件

```powershell
cosmic-dev-tool env init
```

仅在缺失时创建 `config.json`、`environments.json`、`workspaces-registry.json`，
已存在的文件不会被覆盖。成功返回 `data: {}`。

#### `env add` — 新增/更新环境（先验证，成功后写入）

```powershell
$env:COSMIC_APP_SECRET = Get-Content secret.txt -Raw
Get-Content monitor.txt | cosmic-dev-tool env add --id demo_uat --name 示例UAT `
  --domain https://cosmic-uat.example.com/ierp `
  --account-id <accountId> --tenantid demo-ierp `
  --app-id demo_app --user <user> --monitor-user admin --monitor-password-stdin `
  --sql-api-url "/kapi/v2/demo/demo_devportal_ext/AI-Tool" `
  --lib-dir "D:/Kingdee/Projects/demo/mservice-cosmic/lib" `
  --set-default
```

应用密钥来源顺序：`--app-secret-stdin` → `--app-secret`（不推荐，会进入 shell
历史）→ 环境变量 `COSMIC_APP_SECRET`。`--app-secret` 与 `--app-secret-stdin`
互斥（同时传返回 `INVALID_ARGUMENT`，exit 2）；stdin 为空同样拒绝。

Monitor Eye 密码来源顺序：`--monitor-password-stdin` → `--monitor-password`（不推荐）
→ 环境变量 `COSMIC_MONITOR_PASSWORD`。`--monitor-password` 与 `--monitor-password-stdin`
互斥（同时传返回 `INVALID_ARGUMENT`，exit 2）；stdin 为空同样拒绝。
`--app-secret-stdin` 与 `--monitor-password-stdin` 都从标准输入读取，不能同时使用；
请用环境变量 `COSMIC_APP_SECRET` 或 `COSMIC_MONITOR_PASSWORD` 提供其中一个。

执行顺序：配置校验 → 鉴权 → 元数据检查（`pc_devportal_main`）→ SQL 验证
（配置了 `sql_api_url` 时）→ 全部通过才写入 `environments.json`。任何一步失败
都不会落盘。成功返回 `{"env": "<id>", "saved": true}`。

#### `env list`

```powershell
cosmic-dev-tool env list
```

输出 `data.environments[]`（id/name/domain/tenantid/default 等；不包含 `appSecret` 与
`monitor_password`）。

#### `env show`

```powershell
cosmic-dev-tool env show --id demo_uat
cosmic-dev-tool env show --id demo_uat --show-secrets
```

`data` 为该环境配置对象（结构与 `environments.json` 元素一致）。默认移除
`appSecret` 与 `monitor_password` 字段；只有显式传入 `--show-secrets` 时才回显这两个密钥。
**永不**显示运行时 token、Monitor Eye Cookie 与 CSRF token。`env list` 同样不输出这两个密钥。

#### `env test`

```powershell
cosmic-dev-tool env test --id demo_uat
```

返回 `env` / `appToken` / `accessToken` / `metadata` / `sql` 状态；
未配置 `sql_api_url` 时 `sql` 为 `skipped` 并在 stderr 告警 `SQL_API_URL_MISSING`。

#### 规划能力

`env remove --id <id>`、`env default --id <id>` 为设计文档保留的规划命令，
当前返回 `COMMAND_NOT_IMPLEMENTED`（exit 2）。对应的删除/设默认操作可手工编辑
`config.json` / `environments.json` 完成。

### 5.2 `workspace`：工作区管理

```powershell
cosmic-dev-tool workspace list
cosmic-dev-tool workspace show --path D:/Kingdee/Projects/demo/app
cosmic-dev-tool workspace add --id demo_uat --path D:/Kingdee/Projects/demo/app
```

- `list` 输出 `data.workspaces[]`（id/path）。
- `show` 返回该路径绑定的环境；未注册时返回 `WORKSPACE_NOT_FOUND`。
- `add` 要求环境已存在、路径为已存在目录，成功返回 `{"workspace":{"id","path"}}`。
- `workspace remove`、`workspace scan` 为规划命令，当前返回
  `COMMAND_NOT_IMPLEMENTED`（exit 2）。

### 5.3 `metadata`：元数据

`metadata` 只有三个命令，职责分离：

| 命令 | 来源 | 环境要求 |
|---|---|---|
| `metadata form --form <标识>` | 远程表单元数据 + 实体元数据 | 必须显式 `--env` 或 `--workspace` |
| `metadata entity --entity <标识>` | 远程实体元数据 | 必须显式 `--env` 或 `--workspace` |
| `metadata local --file <路径>` | 本地文件（表单/实体/部署 `.dym`） | 不依赖环境 |

通用参数：

| 参数 | 说明 |
|---|---|
| `--format json`（默认） | 输出统一 JSON 文档（见 5.3.4） |
| `--format xml` | 输出原始 XML；未指定 `--output` 时直接写 stdout |
| `--summary` | 仅 `--format json` 可用；输出精简摘要（docId/identity/classification/stats/businessObjects 概要），与 `--format xml` 冲突时返回 `FORMAT_CONFLICT`（exit 2） |
| `--output <path>` | 把 JSON 信封或 XML 写入文件 |

#### 5.3.1 `metadata form`

```powershell
cosmic-dev-tool metadata form --form pc_devportal_main --env demo_uat
cosmic-dev-tool metadata form --form pc_devportal_main --env demo_uat --output form.json
cosmic-dev-tool metadata form --form pc_devportal_main --env demo_uat --format xml --output form.xml
```

`--output` 与 `lib` 的行为一致：JSON 模式把完整成功信封写入文件，stdout 仍打印信封；
`--format xml` 则把原始 XML 写入文件，stdout 返回文件摘要。

执行流程：

1. 按 `--form` 获取表单元数据 XML。
2. 只从根节点 `FormMetadata/EntityId` 解析实体元数据标识（**不使用**模板页面或
   布局中的 EntityId）。
3. 按该实体标识获取实体元数据 XML。
4. 两份 XML 合并转换为一篇统一文档（`data` 即文档本身）。

根节点缺少 `EntityId` 时返回 `METADATA_NOT_FOUND`，提示可改用 `--format xml`
查看原始表单元数据。

#### 5.3.2 `metadata entity`

```powershell
cosmic-dev-tool metadata entity --entity kdtest_bill --env demo_uat
cosmic-dev-tool metadata entity --entity kdtest_bill --env demo_uat --format xml
```

按传入的实体元数据标识直接获取并转换为统一文档，不再从表单推导。
（实体 XML 根节点 `Id`/`Key` 决定文档 `docId`。）

#### 5.3.3 `metadata local`

```powershell
cosmic-dev-tool metadata local --file "D:/.../metadata/demo_paybill.dym"
cosmic-dev-tool metadata local --file "D:/.../FormMetadata.xml" --output out.json
cosmic-dev-tool metadata local --file "D:/.../FormMetadata.xml" --format xml --output out.xml
```

支持三类根节点，按实际 XML 自动分派：

| 根节点 | 输入 | 输出 |
|---|---|---|
| `FormMetadata` | 表单 XML | 表单统一文档（无实体层时仅页面结构） |
| `EntityMetadata` | 实体 XML | 实体统一文档 |
| `DeployMetadata` | 本地部署 `.dym` | 部署文档（内含各设计项配对的子文档） |

`--format xml` 原样输出文件字节，不做解析。文件不存在返回
`LOCAL_FILE_READ_FAILED`（exit 5）；不支持的其他根节点返回
`CONFIG_INVALID` 并给出 `rootTag`。

部署文件处理：把同 `Number` 的 `DesignFormMeta` 与 `DesignEntityMeta` 配对，
复用表单/实体转换生成子文档；扩展表单中 `ParentId` 指向基础表单容器的控件
无法挂入当前控件树时，保留在 `pages[].orphanControls`（含 `parentId` 与
`xmlAttributes`），不丢弃 XML 信息。

#### 5.3.4 统一 JSON 文档结构

详细设计见 [元数据统一JSON结构设计.md](design/元数据统一JSON结构设计.md)，
完整样例见 [unified-metadata-sample.json](design/samples/unified-metadata-sample.json)。
顶层结构：

| 字段 | 说明 |
|---|---|
| `docId` | 文档标识：表单取根节点 `Key`；实体取 `Key` 或 `Id`；部署取首个设计 `Number` |
| `meta` | `sources`（来源路径/根标签/角色）、`schemaVersion`、`truncated`、`stats`、`views` |
| `identity` | 元数据标识与版本信息（id/masterId/bizAppId/version 等） |
| `classification` | `domain`（form/entity/deploy）、`role`、`views`、`hasEntityLayer`、`hasLayout` |
| `businessObjects` | 实体层：主实体/单据体/子单据体及其字段、操作、权限、规则（不扁平化） |
| `pages` | 表单层：页面、控件树、控件属性、数据绑定、页面-实体关联 |
| `relations` | 字段/控件/扩展等关联关系 |
| `extensions` | 扩展元素清单 |
| `deploy` | 仅部署文档：部署头信息与 `designs[]`（role/kind/design/document） |

实体文档的数据库路由取 `data.businessObjects[].storage.dbRoute`，表名取
`storage.tableName`。表单文档的页面控件与实体字段分离存放在 `pages` 与
`businessObjects`，通过 `relations` 和 `page.entityId` 关联。

`--summary` 摘要保留 `docId`、`schemaVersion`、`stats`、`views`、完整
`identity` 与 `classification`，以及每个业务对象的概要：`id/key/name/kind`、
`storage`、`fieldCount`、`entries[]`（`key/name/kind/tableName/fieldCount`）；
不包含完整字段清单、操作、权限、控件树与 `pages`。部署文档的 `deploy.designs[]`
同样只保留角色、标识、模型类型与子文档业务对象概要。

#### 5.3.5 元数据标识检索与获取流程

Metadata 模块不提供搜索命令；名称/标识模糊查询走预置 SQL，流程如下：

```text
sql preset --type getMetaInfoByNumberOrNameLike --keyword <关键字>
        ↓
读取候选列表（fid/fname/fnumber/fmodeltype 等）
        ↓
候选唯一？ 否 → 由开发人员或 Agent 根据候选信息显式选择（工具不默认取第一条）
        ↓
metadata form --form <表单元数据标识>
        ↓
从表单根节点解析实体元数据标识
        ↓
metadata entity --entity <实体元数据标识>
```

约束：不得用扩展标识或布局标识代替实体元数据标识；`metadata entity` 只按
传入的实体标识获取，不再自行推导。

### 5.4 `sql`：查询

#### `sql query` — 自定义 SQL / SQL 文件

```powershell
cosmic-dev-tool sql query --db-route sys --sql "SELECT fid,fnumber FROM t_sec_user WHERE fid = 1;" --env demo_uat
cosmic-dev-tool sql query --db-route sys --file query.sql --env demo_uat
cosmic-dev-tool sql query --db-route sys --sql "SELECT 1" --dry-run   # 仅守卫+路由校验
cosmic-dev-tool sql query --db-route sys --sql "SELECT fid FROM t_sec_user;" --env demo_uat --max-rows 100 --retry 2
cosmic-dev-tool sql query --db-route sys --sql "SELECT fid,fnumber FROM t_sec_user WHERE fid = 1;" --env demo_uat --output result.json
```

- `--db-route` 必填，工具**不自动推断**；可从实体统一文档
  `data.businessObjects[].storage.dbRoute` 获取（也可先查 `metadata entity`）。
- `--sql` 与 `--file` 互斥且必填其一。
- `--dry-run` 只做守卫与路由校验：不加载配置、不发 HTTP、无需 `--env`。
- `--max-rows <n>` 必填大于 0；在服务端返回后本地截断 `rows`，此时输出增加
  `truncated: true` 与 `totalRowCount`，并在 stderr 输出 `SQL_ROWS_TRUNCATED` 告警
  （不限制服务端实际返回行数）。
- `--retry <n>` 默认 `1`，最大按 `5` 处理，`0` 关闭自动重试；仅对
  `details.retryable == true` 的瞬时错误重试，指数退避并带抖动；每次重试在 stderr
  输出 `SQL_RETRY` 告警。

**只读守卫规则**（命中返回 `SQL_REJECTED`，exit 7；`details.reason` 给出原因）：

- 首关键字必须为 `SELECT` 或 `WITH`（`WITH` 内部的 DML/DDL 同样拒绝）
- 拒绝：INSERT/UPDATE/DELETE/MERGE、CREATE/ALTER/DROP/TRUNCATE/RENAME、
  GRANT/REVOKE、CALL/EXEC/DECLARE/SET/USE、INTO/OUTFILE/LOAD_FILE、
  FOR UPDATE / FOR SHARE / LOCK IN SHARE MODE、SLEEP/BENCHMARK/WAITFOR、
  `sp_`/`xp_` 过程
- 拒绝多语句与 `?` 占位符（`SQL_PLACEHOLDER_NOT_SUPPORTED`）
- 拒绝 `SELECT *`（`details.reason = "SELECT_STAR"`）：包含 `SELECT *`、
  `SELECT DISTINCT *`、`SELECT ALL *`、`t.*` 与选择列表中的 `, *`；
  `COUNT(*)`、乘法表达式、字符串/注释中的 `*` 不误判
- 语句首 token 为 `SHOW`/`DESC`/`DESCRIBE`/`EXPLAIN` 时拒绝；
  `ORDER BY col DESC` 合法
- 字符串、`--`/`/* */` 注释内的关键字不会被误判

**SQL 错误分类**（`error.details` 始终包含 `endpoint/httpStatus/apiErrorCode/apiMessage`，
`apiMessage` 超过 500 字符时截断并标记 `apiMessageTruncated: true`）：

| `error.code` | 退出码 | 触发场景 | 关键详情 |
|---|---|---|---|
| `SQL_API_UNAVAILABLE` | 4 | 服务端瞬时不可用（Dubbo 服务不可用/invoker 列表为空/超时/连接拒绝等） | `errorClass=TRANSIENT`、`retryable=true`（会按 `--retry` 重试） |
| `SQL_API_ERROR` | 4 | 其他 API 错误；dbRoute 未配置数据源 | 路由错误时 `errorClass=ROUTE_UNAVAILABLE`，不可重试 |
| `SQL_REJECTED` | 7 | 本地守卫拒绝；或服务端 KSQL 限制器拒绝（如 KSQL disable select *） | 服务端拒绝时 `errorClass=SERVER_GUARD`、`origin=server` |
| `SQL_EXECUTION_FAILED` | 4 | 表/列不存在、语法错误 | `reason=OBJECT_NOT_FOUND`/`COLUMN_NOT_FOUND`（附 `objectName`）或 `SYNTAX_ERROR` |
| `SQL_PERMISSION_DENIED` | 4 | 数据库权限不足 | `errorClass=PERMISSION` |

错误 `message` 只保留首条有效错误摘要（最多 300 字符），检测到 TraceId 时追加
`(TraceId=...)`，不再把整段 Java 堆栈塞进 `message`。

成功输出：

```json
{
  "dbRoute": "sys",
  "sql": "SELECT ...",
  "rowCount": 1,
  "columns": ["fid", "fnumber"],
  "rows": [ { "fid": "1", "fnumber": "administrator" } ],
  "api": { "errorCode": "0", "message": "...", "status": true },
  "elapsedMs": 210
}
```

#### `sql columns` — 查询表字段清单

```powershell
cosmic-dev-tool sql columns --db-route sys.meta --table t_meta_entitydesign --env demo_uat
cosmic-dev-tool sql columns --db-route sys --table t_demo --dialect oracle --schema APPDATA --env demo_uat
```

- 按 `--dialect`（`mysql` 默认、`oracle`、`postgres`/`pg`、`sqlserver`/`mssql`、
  `dm`/`dameng`）生成查询数据库元数据的只读 SQL，再经只读守卫与远程查询返回列清单。
- `--table` 与可选 `--schema` 仅接受字母、数字、`_`、`$`；非法标识直接返回
  `INVALID_ARGUMENT`（`reason=INVALID_IDENTIFIER`，exit 2），不会发起远程调用。
- 支持 `--retry <n>`（默认 `1`）。
- 输出在通用 SQL 结果结构上增加 `dialect`、`table`、可选 `schema` 与 `columnCount`。

#### `sql preset` — 预置查询

```powershell
cosmic-dev-tool sql preset --type getMetaInfoByNumberOrNameLike --keyword barcode --env demo_uat
```

当前预置类型 `getMetaInfoByNumberOrNameLike` 按元数据标识/名称关键字返回候选。
`sql preset` 支持 `--retry <n>`（默认 `1`）。

`sql query`、`sql columns` 与 `sql preset` 都支持 `--output <path>`：把完整 JSON
信封写入文件，stdout 仍打印信封（加 `--output-summary` 时仅打印文件摘要），
行为与 `lib` 一致。

输出：

```json
{
  "presetType": "getMetaInfoByNumberOrNameLike",
  "keyword": "barcode",
  "rowCount": 2,
  "columns": ["fid", "fname", "fnumber", "fmodeltype"],
  "rows": [ { "fid": "...", "fnumber": "...", "fname": "...", "fmodeltype": "..." } ],
  "api": { "errorCode": "0", "message": "...", "status": true },
  "elapsedMs": 180
}
```

服务端返回单个对象时也归一化为单元素数组，调用方始终按 `rows[]` 处理。

### 5.5 `lib`：JAR 索引与源码

索引数据库：`db/{env_id}-lib.db`（SQLite，按环境隔离）。

#### `lib init` — 建立索引

```powershell
cosmic-dev-tool lib init            # 首次；已存在数据库时报 LIB_DB_EXISTS
cosmic-dev-tool lib init --force    # 删除重建（源码缓存会丢失）
```

扫描 `lib_dir` 全部 `*.jar`（含嵌套 jar，`!` 连接路径，默认最深 3 层）。
同名类去重规则：mtime 最新 → 非 sources.jar → relativePath 字典序小。

输出：

```json
{
  "dbPath": "...\\db\\demo_uat-lib.db",
  "env": "demo_uat",
  "rootPath": "D:/Kingdee/.../lib",
  "jarCount": 3713,
  "classCount": 715710,
  "nestedJarCount": 10,
  "skippedJarCount": 0,
  "durationMs": 80471
}
```

损坏/过深的 jar 会被跳过并告警；`skippedJarCount > 0` 时 exit 8（部分成功）。

#### `lib sync` — 增量同步

```powershell
cosmic-dev-tool lib sync --preview   # 只预览差异，不写库
cosmic-dev-tool lib sync
```

按 relativePath + SHA-256 判定新增/变更/删除，失效相关源码缓存。
输出 `added/updated/removed/unchanged`、对应 jar 相对路径列表、`classCount`、
`cacheInvalidated`、`preview`、`skippedJarCount`、`durationMs`，以及差异明细
`jarList[]`：

| 字段 | 说明 |
|---|---|
| `catalog` | JAR 分类目录（相对 `lib_dir`） |
| `jarName` | JAR 文件名 |
| `sha256` | 当前文件 SHA-256；删除项为 `null` |
| `oldSha256` | 索引中的旧 SHA-256；新增项为 `null` |
| `updateTime` | 文件更新时间（UTC ISO-8601），未知时为 `null` |

#### `lib find` — 查找类

```powershell
cosmic-dev-tool lib find --class kd.bos.entity.datamodel.IDataModel
cosmic-dev-tool lib find --class IDataModel    # 简单名，多匹配时 ambiguous=true
cosmic-dev-tool lib find --class IDataModel --package kd.bos.entity.datamodel --jar-name bos-entity-metadata-8.0.jar
```

`--package`、`--jar-name` 为精确过滤条件，可与简单名组合缩小范围。
每次匹配包含 `className/simpleName/packageName/jarId/jarName/jarPath/
relativePath/jarSha256/nestedDepth/classEntry/sourceStatus`。
未命中返回 `LIB_CLASS_NOT_FOUND`（exit 6），`details` 回显类名与过滤条件。

#### `lib source` — 获取源码

```powershell
cosmic-dev-tool lib source --class kd.bos.entity.datamodel.IDataModel
cosmic-dev-tool lib source --class com.foo.Bar --jar-name demo-api-1.0.jar
cosmic-dev-tool lib source --class com.foo.Bar --jar-id <sha256>  # 与 --jar-name 互斥
cosmic-dev-tool lib source --class com.foo.Bar --force               # 跳过缓存
```

源码获取顺序：

1. 工作区项目源码（注册表绑定；多处候选取最短路径并告警）
2. 本地缓存（jar SHA 校验）
3. 同名 sources.jar（同目录 + artifact 前缀配对）
4. CFR 反编译 class（超时 120s；成功写入缓存）

输出 `className/packageName/source/sourceInfo`，`sourceInfo` 字段：

| 字段 | 说明 |
|---|---|
| `sourceType` | `project` / `cache` / `sources_jar` / `decompile` |
| `jarId` / `jarName` / `jarSha256` | 实际命中的 JAR；项目源码为 `null` |
| `classEntry` | Class 在 JAR 中的条目路径；项目源码可为 `null` |
| `sourcePath` | 项目源码绝对路径；非项目源码为 `null` |
| `cached` | 是否命中源码缓存 |
| `totalLines` / `returnedLines` / `truncated` | 源码行数信息（当前不截断） |

`--jar-id` 与 `--jar-name` 只能传其一（同时传返回 `INVALID_ARGUMENT`）；
`--jar-id` 不存在返回 `JAR_NOT_FOUND`。

#### 规划能力

`lib methods|fields|hierarchy|references|annotations|dependencies` 已在正式设计
文档中保留，当前返回 `COMMAND_NOT_IMPLEMENTED`（exit 2），并回显 `command`
与 `class`。

### 5.6 `monitor`：Monitor Eye 日志查询

Monitor Eye 服务地址由环境配置的 `domain` 拼接 `/monitor/eye`，使用环境中的
`monitor_user` / `monitor_password` 登录。该凭据与会话**独立于**苍穹应用
`user`/`appId`/`appSecret` 与 token，`monitor` 命令不要求配置应用密钥。

#### 通用认证与验证码参数

以下参数可同时用于 `monitor login` 与 `monitor query`：

| 参数 | 说明 |
|---|---|
| `--force-relogin`（别名 `--force`） | 忽略当前会话缓存，强制重新登录 |
| `--captcha <文本>` | 人工识别出的验证码文本；用于服务端启用验证码时的二次调用 |
| `--login-id <id>` | 与 `--captcha` 联用的 `loginId`；缺省使用本次 `verifyCode` 返回值 |
| `--captcha-image <path>` | 验证码图片保存路径；缺省 `db/monitor-captcha-<env>.jpg` |
| `--no-ocr` | 兼容参数；当前版本未内置 OCR 引擎，始终使用人工验证码流程 |

**验证码限制**：当前版本不包含自动 OCR，也**不会阻塞等待 stdin**。当服务端返回
`enable=true` 时，首次调用返回可恢复错误 `MONITOR_CAPTCHA_REQUIRED`（exit 3），
`error.details` 提供 `loginId` 与 `captchaImage` 路径；人工查看图片后，带上
`--captcha` 与 `--login-id` 重新执行同一命令完成登录：

```powershell
# 首次：获取并保存验证码图片
cosmic-dev-tool monitor login
# 返回 MONITOR_CAPTCHA_REQUIRED，details.captchaImage 指向图片，details.loginId 为登录会话标识

# 再次：提交人工识别的验证码
cosmic-dev-tool monitor login --captcha <验证码> --login-id <loginId>
```

#### `monitor login` — 登录并建立会话

```powershell
cosmic-dev-tool monitor login
cosmic-dev-tool monitor login --force-relogin
```

成功输出：

```json
{
  "env": "demo_uat",
  "monitorUrl": "https://example.com/ierp/monitor/eye",
  "username": "admin",
  "sessionReused": false,
  "sessionCached": true
}
```

- 默认优先复用本地会话缓存；复用前调用 `/user/info`（失败时回退 `/hasToken`）向服务端校验。
- 会话缓存位于 `db/monitor-session-{env_id}-{userHash}.json`，按环境、base URL、用户名隔离，
  版本化存储，TTL 30 分钟（1800 秒），文件写入采用原子替换。
- 并发登录使用文件锁，避免同一环境/账号同时刷新会话；缓存读写失败不会泄露会话内容。
- 登录流程：`/verifyCode` → `/getPublicKey`（GET 返回非 JSON 时回退 POST 表单）→ RSA-OAEP/SHA-1
  加密密码 → `/login`；要求响应 `code == 0` 且携带 `monitor-csrf-token` 与认证 Cookie。

#### `monitor query` — 查询日志并自动分析

```powershell
cosmic-dev-tool monitor query --trace-id bf94dffc1e3146ce --hours 24
cosmic-dev-tool monitor query --trace-id bf94dffc1e3146ce --keyword PkUtil --hours 24 --raw 5
cosmic-dev-tool monitor query --start-time "2026-12-24 10:00:00" --trace-id bf94dffc1e3146ce
```

| 参数 | 默认值 | 说明 |
|---|---|---|
| `--trace-id <id>`（别名 `--trace`） | 无 | Monitor Eye TraceId |
| `--keyword <text>` | 无 | 关键字；首次服务端查询无命中且有关键字时，自动去掉关键字重查并在本地过滤 |
| `--start-time <time>` | 无 | 开始时间，本地时间 UTC+8，格式 `YYYY-MM-DD HH:MM:SS` |
| `--hours <n>` | `1.0` | 未指定 `--start-time` 时查询最近 n 小时，支持小数，必须大于 0 |
| `--size <n>` | `5000` | 服务端最大返回记录数，必须大于 0 |
| `--raw <n>` | `0` | 在 `data.records` 中附带前 n 条原始记录（0 表示不附带） |

时间窗口发送给服务端时转换为 UTC ISO 格式（如 `2026-12-24T02:00:00.000Z`）。查询默认先调用
`/logQuery`，HTTP 404 时回退 `/logQuery/query`；HTTP 401/403、认证重定向或业务码
`50009`/`401`/`403`/`301` 时清除当前缓存并自动重登一次后重试，二次失败返回
`MONITOR_SESSION_EXPIRED`。

关键字回退：第一次带关键字查询返回空结果时，去掉关键字按相同时间窗口重查；随后对完整
序列化记录做大小写不敏感子串过滤，输出 `keywordFallback: true`，并保留服务端未过滤总数
`serverRecordCount` 与过滤后 `recordCount`。第二次请求失败时返回
`MONITOR_KEYWORD_FALLBACK_FAILED`（不再退化为空成功）。

输出 `data` 字段：

| 字段 | 说明 |
|---|---|
| `env` / `monitorUrl` / `username` | 当前环境、Monitor Eye 地址与登录用户 |
| `traceId` / `keyword` | 查询条件；未提供时为 `null` |
| `timeRange.start` / `timeRange.end` | 实际查询窗口（UTC ISO-8601，`.000Z`） |
| `sessionReused` / `sessionRelogged` | 是否复用缓存、是否在查询过程中自动重登 |
| `recordCount` / `serverRecordCount` | 最终返回记录数 / 服务端原始记录数 |
| `keywordFallback` | 是否触发本地关键字回退过滤 |
| `rawReturned` | 实际附带原始记录数（仅当 `--raw > 0` 时输出 `records` 数组） |
| `analysis` | 自动分析结果，字段见下表 |

`analysis` 结构（与既有 Python 分析契约一致）：

| 字段 | 说明 |
|---|---|
| `total` | 分析记录总数 |
| `trace_id` | 查询 TraceId |
| `errors[]` | ERROR 级别日志（`message`/`className`/`methodName`/`time`/`cost`） |
| `business_errors[]` | 非 ERROR 级别的业务报错（含 `level`，已去重） |
| `sqls[]` | SQL 记录按耗时降序（`cost`/`datasource`/`sql`/`time`） |
| `build_trees[]` | BuildTree 性能信息（`total`/`query`/`zip`/`size`） |
| `context` | 从 `logtags` 提取的上下文（formId/formName/opKey/opMethod/appId/userName/tenantId 等） |
| `summary` | 性能摘要：`total_cost_ms`/`build_tree_total_ms`/`slow_sql_count`/`db_cost_ms`/`redis_count`/`redis_ms`/`error_count`/`web_cost_ms`/`rpc_cost_ms` |

输出支持统一 `--output` / `--output-summary`；stdout 仍为单个 JSON 信封。

#### `monitor status` / `monitor logout`

```powershell
cosmic-dev-tool monitor status
cosmic-dev-tool monitor logout
```

- `status` 输出 `env`/`monitorUrl`/`username`/`cached`/`expired`/`valid`；其中 `valid`
  仅在缓存存在、未过期且经服务端校验通过时为 `true`。
- `logout` 清除当前环境/账号的本地会话缓存，输出 `cleared`（无缓存时为 `false`）。

#### Monitor Eye 错误码

| 错误码 | exit | 说明 |
|---|---|---|
| `MONITOR_CONFIG_MISSING` | 3 | 缺少 `monitor_user` / `monitor_password` |
| `MONITOR_AUTH_FAILED` | 3 | 登录失败、密码错误、缺失 CSRF/Cookie 等（`details.stage`/`reason`） |
| `MONITOR_CAPTCHA_REQUIRED` | 3 | 服务端启用验证码，需人工识别后带 `--captcha`/`--login-id` 重试 |
| `MONITOR_SESSION_EXPIRED` | 3 | 自动重登后仍鉴权失败 |
| `MONITOR_LOGIN_IN_PROGRESS` | 3 | 登录锁被其他进程占用 |
| `MONITOR_QUERY_FAILED` | 4 | 查询接口 HTTP/业务错误（`details.apiCode`/`apiMessage`/`httpStatus`） |
| `MONITOR_KEYWORD_FALLBACK_FAILED` | 4 | 关键字回退第二次请求失败 |
| `MONITOR_RESPONSE_INVALID` | 5 | 登录或查询响应非 JSON / 结构不符合约定 |
| `MONITOR_SESSION_IO_FAILED` | 5 | 会话缓存读写失败 |
| `CONFIG_INVALID_MONITOR_USER` / `CONFIG_INVALID_MONITOR_PASSWORD` | 2 | 配置中 Monitor 字段格式非法 |

---

## 6. 典型工作流

```powershell
# 1. 准备配置（见第 3 节）
# 2. 验证环境
cosmic-dev-tool env test --id demo_uat

# 3. 检索元数据标识（多个候选需人工/Agent 显式选择）
cosmic-dev-tool sql preset --type getMetaInfoByNumberOrNameLike --keyword barcode --env demo_uat

# 4. 取表单 → 解析实体标识 → 取实体（form 命令内部完成合并）
cosmic-dev-tool metadata form --form pc_devportal_main --env demo_uat

# 5. 从实体文档取 dbRoute / tableName，再执行只读 SQL
cosmic-dev-tool metadata entity --entity <实体标识> --env demo_uat
cosmic-dev-tool sql columns --db-route sys --table t_sec_user --env demo_uat
cosmic-dev-tool sql query --db-route sys --sql "SELECT fid,fnumber FROM t_sec_user WHERE fid = 1;"

# 6. 建立 Lib 索引（首次约 1~2 分钟/千 jar）
cosmic-dev-tool lib init
cosmic-dev-tool lib sync --preview

# 7. 找类与取源码
cosmic-dev-tool lib find --class IDataModel
cosmic-dev-tool lib source --class kd.bos.entity.datamodel.IDataModel

# 8. 查询 Monitor Eye 日志（首次启用验证码时按提示人工识别后重试）
cosmic-dev-tool monitor login
cosmic-dev-tool monitor query --trace-id bf94dffc1e3146ce --hours 24
cosmic-dev-tool monitor query --trace-id bf94dffc1e3146ce --keyword PkUtil --raw 5
```

---

## 7. 安全说明

- 配置文件允许明文保存凭据（本地使用要求），但日志、stderr、错误信封中
  **永不**出现 token / Cookie / appSecret / monitor_password / Monitor Eye CSRF token /
  RSA 密文 / 验证码图片内容（日志写入前统一脱敏为 `***`）。
- `env list`/`env show` 默认隐藏 `appSecret` 与 `monitor_password`；仅 `env show --show-secrets` 显式回显。
  例外：`MONITOR_CAPTCHA_REQUIRED` 可恢复错误信封会保留完成两步验证码登录所需的
  `loginId` 与验证码图片路径。
- Monitor Eye 凭据与会话独立于苍穹应用凭据和 token；会话缓存仅存放在本地 `db/`（已被忽略），
  不写入日志或 stdout。
- 新增环境优先通过 `--app-secret-stdin` / `COSMIC_APP_SECRET` 与
  `--monitor-password-stdin` / `COSMIC_MONITOR_PASSWORD` 提供密钥。
- token 仅保存在内存；刷新在 HTTP 301/302/307/308/401 时自动进行一次。
- Monitor Eye 查询自动重登同一命令最多进行一次，避免认证失败循环。
- SQL 工具仅允许只读语句；服务端仍建议使用只读数据库账号。
- SQL 文本仅在 `--verbose` 时写入日志，且截断至 2KB。
- 不提供跳过 TLS 校验的选项；证书失败不会静默降级。

---

## 8. 常见问题

| 现象 | 原因与处理 |
|---|---|
| exit 3，`CONFIG_NOT_FOUND` | 缺少 `config/config.json`；先 `cosmic-dev-tool env init` 或复制示例并填写 |
| exit 3，`ENV_NOT_FOUND` | 环境 id 不存在；`cosmic-dev-tool env list` 查看，或用 `--env` 指定 |
| exit 3，`ENV_NOT_SELECTED` | 未显式指定环境且无默认/唯一环境；用 `--env` 或 `--workspace` |
| `CONFIG_INVALID_DOMAIN` | domain 必须包含 `/ierp` |
| `SQL_API_URL_MISSING` | 环境未配置 `sql_api_url`；`env add` 或手动补充 |
| exit 7，`SQL_REJECTED` | 非只读语句/多语句/`?`/INTO/FOR UPDATE/`SELECT *` 等；`details.reason` 给出原因（`SELECT_STAR` 时改用 `sql columns` 取列名） |
| exit 7，`SQL_REJECTED` 且 `origin=server` | 服务端 KSQL 限制器拒绝（如 `ksql disable select *`）；显式列出列名，可用 `sql columns` 查询 |
| exit 7，`SQL_PLACEHOLDER_NOT_SUPPORTED` | SQL 含 `?` 占位符；改为内联字面量 |
| exit 4，`SQL_API_UNAVAILABLE` | 服务端瞬时不可用（Dubbo 路由/超时等）；只读查询默认自动重试一次，可用 `--retry` 调整 |
| exit 4，`SQL_EXECUTION_FAILED` | 表/列不存在或语法错误；`details.reason` 为 `OBJECT_NOT_FOUND`/`COLUMN_NOT_FOUND`/`SYNTAX_ERROR`，可用 `sql columns` 核对列名 |
| exit 4，`SQL_PERMISSION_DENIED` | 数据库权限不足；检查数据库账号权限 |
| exit 4，`SQL_API_ERROR` 且 `errorClass=ROUTE_UNAVAILABLE` | dbRoute 未配置数据源；核对实体文档中的 `storage.dbRoute` |
| `LIB_DB_EXISTS` | 索引已存在；增量用 `lib sync`，重建用 `lib init --force`（会清空源码缓存） |
| `LIB_DB_NOT_INITIALIZED` | 先执行 `cosmic-dev-tool lib init` |
| `LIB_DIR_MISSING` | 环境未配置 `lib_dir` 或路径不存在 |
| exit 8，`PARTIAL_SUCCESS` | 部分 jar 损坏被跳过；检查 stderr 中 `JAR_CORRUPT` 等告警 |
| `DECOMPILER_UNAVAILABLE` | `javaPath` 不可执行；或显式配置的 `cfrJar` 不存在（移除该配置以使用内置 CFR） |
| `DECOMPILE_TIMEOUT` | CFR 超过 120s；检查 Java/大 jar，或改为提供 sources.jar |
| `LIB_CLASS_NOT_FOUND` | 先 `lib init/sync`；确认 FQCN（内部类保留 `$`）或过滤条件 |
| `LIB_CLASS_AMBIGUOUS` | 简单类名命中多个源码来源；用 `--jar-id`/`--jar-name` 限定 |
| `JAR_NOT_FOUND` | `--jar-id` 不在索引中；先 `lib sync` 或检查 id |
| `WORKSPACE_NOT_FOUND` | 工作区未注册或路径不存在；`cosmic-dev-tool workspace add` 注册 |
| `METADATA_NOT_FOUND` | 表单元数据缺少根 `EntityId`；检查表单实体绑定或改用 `--format xml` |
| `LOCAL_FILE_READ_FAILED` | `--file` 路径不存在或不可读（exit 5） |
| `UNSUPPORTED_METADATA_ROOT` / `CONFIG_INVALID` | 本地文件不是 FormMetadata/EntityMetadata/DeployMetadata；检查 `rootTag` |
| `COMMAND_NOT_IMPLEMENTED` | 调用了保留的规划命令；当前版本未实现（exit 2） |
| exit 3，`MONITOR_CONFIG_MISSING` | 环境缺少 `monitor_user` 或 `monitor_password`；补齐环境配置 |
| exit 3，`MONITOR_CAPTCHA_REQUIRED` | 服务端启用验证码；查看 `details.captchaImage` 图片，带 `--captcha <文本> --login-id <details.loginId>` 重跑 |
| exit 3，`MONITOR_AUTH_FAILED` | Monitor Eye 用户名/密码错误、缺失 CSRF/Cookie 或被限制；查看 `details.reason` |
| exit 3，`MONITOR_SESSION_EXPIRED` | 自动重登后仍鉴权失败；检查账号状态或使用 `--force-relogin` |
| exit 4，`MONITOR_QUERY_FAILED` | Monitor Eye 查询接口失败；查看 `details.httpStatus`/`details.apiCode`/`details.apiMessage` |
| exit 4，`MONITOR_KEYWORD_FALLBACK_FAILED` | 关键字无命中后去关键字重查失败；去掉 `--keyword` 或缩小时间范围重试 |
| exit 5，`MONITOR_RESPONSE_INVALID` | Monitor Eye 返回非 JSON 或数据结构异常；确认 `domain` 指向正确且未被网关拦截 |

---

## 9. 开发者：构建与测试

要求 Rust 1.100.0（edition 2024）与 C 工具链（`rusqlite` bundled 需编译 SQLite）。
Windows 可用 VS Build Tools（MSVC），或便携 MinGW-w64：解压后仅把其 `bin`
加入当前 shell 的 `PATH` 再构建：

```powershell
$env:PATH = "C:\path\to\mingw64\bin;$env:PATH"
cargo build --release
```

质量门禁（提交前）：

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

工程结构：`crates/cosmic-common`（配置/错误/鉴权/日志/进度）、
`cosmic-sql`（只读守卫/API）、`cosmic-metadata`（在线获取/统一 JSON 转换）、
`cosmic-monitor`（Monitor Eye 登录/会话/RSA/查询/日志分析）、
`cosmic-lib`（扫描/SQLite/源码/CFR）、`cosmic-cli`（命令路由与信封）。
Monitor Eye 集成测试使用本地 Mock HTTP 服务，不访问真实环境。
