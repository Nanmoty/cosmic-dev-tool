# cosmic-dev-tool 使用文档

面向金蝶云苍穹（Cosmic）开发者的本地命令行工具，用一个可执行文件完成日常开发链路：

| 能力 | 命令入口 | 典型用途 |
| --- | --- | --- |
| 环境接入与连通性验证 | `env` / `workspace` | 登记租户、账号、SQL/Monitor 地址，绑定本地工作区 |
| SSO 会话鉴权与网关排障 | `auth` / `env doctor` | 导入/查看/清除会话凭据，诊断 SSO 网关、代理、证书与连通性 |
| 元数据获取与整理 | `metadata` | 拉取表单/实体元数据，输出统一 JSON（可摘要） |
| 只读 SQL 与表结构查询 | `sql` | 带本地只读守卫的查询、列清单生成、预设查询 |
| Lib/JAR 类与源码检索 | `lib` | 为本地 JAR 建索引，按类名找类、按类找源码（项目源/缓存/sources.jar/CFR 反编译） |
| Monitor 日志抓取与分析 | `monitor` | 登录监控平台，按链路/关键字抓日志并汇总错误、慢 SQL、耗时 |

设计目标：**单命令、确定性输出、可脚本编排**——stdout 只输出结果信封（JSON，或显式要求的 XML），进度/告警/调试走 stderr，凭据与日志脱敏，写操作可控。

- 可执行文件：`cosmic-dev-tool.exe`（随发布包直接提供；放入 `PATH` 后下文示例简写为 `cosmic-dev-tool`）
- 更细的设计见文末[扩展阅读](#9-扩展阅读)。

---

## 目录

1. [快速开始](#1-快速开始)
2. [运行目录与文件](#2-运行目录与文件)
3. [配置说明](#3-配置说明)
4. [通用约定（输出、退出码、日志、重试）](#4-通用约定输出退出码日志重试)
5. [命令参考](#5-命令参考)
   - [env 环境配置](#51-env-环境配置)
   - [workspace 工作区注册表](#52-workspace-工作区注册表)
   - [metadata 元数据](#53-metadata-元数据)
   - [sql 只读查询](#54-sql-只读查询)
   - [lib JAR 索引与源码](#55-lib-jar-索引与源码)
   - [monitor 日志监控](#56-monitor-日志监控)
   - [规划中命令](#57-规划中命令planned)
   - [auth 会话凭据管理](#58-auth-会话凭据管理)
6. [典型工作流](#6-典型工作流)
   - [SSO 网关环境接入与排障](#67-sso-网关环境接入与排障)
7. [错误码速查](#7-错误码速查)
8. [安全说明](#8-安全说明)
9. [扩展阅读](#9-扩展阅读)

---

## 1. 快速开始

首次使用先初始化配置骨架（只创建缺失文件，不覆盖已有内容）：

```powershell
cosmic-dev-tool env init
```

等价于在 `<tool_dir>\config\` 下创建 `config.json`、`environments.json`、`workspaces-registry.json` 三个文件，约定见[第 3 节](#3-配置说明)。

### 1.1 接入一个环境

`env add` 会**在保存前完成在线验证**（应用登录 → metadata 表单 `pc_devportal_main` → 配置了 `sql_api_url` 时执行 `SELECT 1`），任一步失败则不落盘。

```powershell
# 先准备只含密钥的临时文件（示例路径），再从 stdin 传入；命令不会弹出输入提示
Get-Content D:\secrets\app-secret.txt | cosmic-dev-tool env add `
  --id prod `
  --name "生产环境" `
  --domain "https://your-tenant.kingdee.com" `
  --account-id "your-account-id" `
  --tenantid "your-tenant-id" `
  --sql-api-url "/ierp/example/sql-api" `
  --user "your-username" `
  --app-id "your-app-id" `
  --app-secret-stdin
# 也可以直接 --app-secret（会进入命令历史），或预先导出 COSMIC_APP_SECRET
```

`--app-secret-stdin` 从标准输入读取到 EOF 并去除首尾空白：管道或重定向均可；在交互终端中直接执行会一直等待输入，需按 `Ctrl+Z` 后回车（Windows）结束输入。使用后请删除明文密钥文件。

**SSO 网关环境**（`getAppToken.do` 被网关 302 拦截、浏览器登录返回非 `/ierp` 地址）无需本地 MITM 代理或临时根证书，使用「应用凭据 + 浏览器会话 Cookie」或「外部 app_token」即可接入：

```powershell
# 1) 登记环境：env add 保存前需在线验证，因此首次需同时提供会话凭据（cookie 文件或 app_token）
#    session_cookie_ref 可选，缺省 <env_id>:session
cosmic-dev-tool env add --id prod --name "生产环境" `
  --domain "https://your-tenant.example.com/ierp" `
  --account-id "your-account-id" --tenantid "your-tenant-id" `
  --user "your-username" --app-id "your-app-id" --app-secret-stdin `
  --sql-api-url "/ierp/example/sql-api" --session-required `
  --cookie-file "D:\secrets\cookie.txt"

# 2) 从浏览器只读导入会话 Cookie 到加密凭据库（或粘贴到 stdin）
cosmic-dev-tool auth import-cookie --env prod --from-browser edge
Get-Content D:\secrets\cookie.txt | cosmic-dev-tool auth import-cookie --env prod --stdin

# 3) 排障与全链路验证（--verbose 输出逐阶段鉴权 trace）
cosmic-dev-tool env doctor --env prod
cosmic-dev-tool env test --id prod --verbose
```

外部已签发的第三方应用令牌可直接通过 `--app-token` / `COSMIC_APP_TOKEN` 复用，跳过 `getAppToken.do`：

```powershell
$env:COSMIC_APP_TOKEN = "<external-app-token>"
cosmic-dev-tool env test --id prod
```

### 1.2 绑定工作区并验证

```powershell
# 绑定本地代码目录到环境（registry 一个环境一个工作区，重复 add 为覆盖）
cosmic-dev-tool workspace add --id prod --path "D:\Kingdee\my-project"

# 列出/查看（默认隐藏 appSecret、monitor_password）
cosmic-dev-tool env list
cosmic-dev-tool env show --id prod
cosmic-dev-tool workspace list
cosmic-dev-tool workspace show --path "D:\Kingdee\my-project"

# 再次做全链路连通性验证
cosmic-dev-tool env test --id prod
```

### 1.3 常用命令一览

```powershell
cosmic-dev-tool sql query --db-route "your_db_route" --sql "SELECT 1;"
cosmic-dev-tool sql columns --db-route "your_db_route" --table t_demo
cosmic-dev-tool metadata form --form pc_devportal_main
cosmic-dev-tool metadata form --form pc_devportal_main --summary
cosmic-dev-tool lib init --env prod
cosmic-dev-tool lib sync --env prod
cosmic-dev-tool lib find --class "kd.bos.entity.MainEntityType" --env prod
cosmic-dev-tool lib source --class "kd.bos.entity.MainEntityType" --jar-name "xxx.jar" --env prod
cosmic-dev-tool monitor login --env prod
cosmic-dev-tool monitor query --env prod --trace-id "your-trace-id" --raw 5
```

每行命令成功时 stdout 是一行 JSON 信封，退出码为 `0`（警告为部分成功时可为 `8`），可直接被脚本或 AI 工具解析。

---

## 2. 运行目录与文件

### 2.1 `tool_dir` 的确定顺序

1. 环境变量 `COSMIC_HOME` 非空 → 直接使用；
2. 否则从**可执行文件所在目录**开始向上查找同时包含 `config\config.json` 的目录（先查 exe 所在目录，再逐级父目录）；
3. 仍未找到 → 取可执行文件所在目录（取不到当前 exe 路径时退化为当前工作目录）。

### 2.2 文件与目录

| 路径 | 说明 |
| --- | --- |
| `<tool_dir>/config/config.json` | 全局配置（应用凭据、默认环境、运行时参数） |
| `<tool_dir>/config/environments.json` | 环境列表（JSON 数组） |
| `<tool_dir>/config/workspaces-registry.json` | 环境 id → 本地工作区路径（JSON 数组） |
| `<tool_dir>/db/{env_id}-lib.db` | 每个环境独立的 Lib SQLite 索引库（`lib` 使用；待索引的 JAR 目录由环境配置 `lib_dir` 指定，见 3.2 与 5.5） |
| `<tool_dir>/db/auth-credentials.dat` | 会话凭据库（会话 Cookie、app_token、access_token 及过期时间；DPAPI/本机密钥加密信封，不存明文） |
| `<tool_dir>/db/monitor-session-{env_id}-{user哈希前12位}.json` | Monitor 登录会话缓存（过期时间、cookie、csrf token；加密信封存储，旧版明文缓存读取时自动迁移） |
| `<tool_dir>/db/monitor-captcha-{env_id}.jpg` | Monitor 登录验证码图片（可通过 `--captcha-image` 改路径） |
| `<tool_dir>/logs/cosmic.log` | 运行日志（单文件 10MB 轮转，最多保留 5 份） |
| `本地索引/数据库与配置` | `--config` 指定 `config.json` 时，`environments.json` 与 `workspaces-registry.json` 固定解析为该文件**同目录**下的同名文件 |

> 说明：`<tool_dir>/db/`、`<tool_dir>/logs/` 在首次需要时自动创建；`lib_dir` 是"待索引 JAR 所在目录"，索引库文件本身固定放在 `<tool_dir>/db/` 下。

### 2.3 运行时依赖

| 依赖 | 用途 | 要求 |
| --- | --- | --- |
| 操作系统 | 运行可执行文件 | Windows 10/11 x64（当前发布版本仅支持 Windows） |
| Java | `lib source` 在需要 CFR 反编译时调用 | `javaPath`（默认 `java`）指向可执行文件；无 Java 时项目源码/缓存/sources.jar 三条路径仍可用 |
| CFR | 内嵌于可执行文件 | 可用 `config.json` 的 `cfrJar` 指定外部 CFR jar 覆盖内嵌版本 |
| 网络 | 访问苍穹 domain、SQL API、Monitor | 仅 HTTPS 推荐；`http` 且非回环主机只告警不阻断 |

工具不内置 OCR / 不自动识别验证码；`monitor login --no-ocr` 仅为兼容旧脚本保留，无实际作用。

---

## 3. 配置说明

### 3.1 `config.json`

未知字段会被保留/忽略，便于向前兼容。字段：

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `user` | string | — | 应用登录用户名（环境未单独配置时继承） |
| `appId` | string | — | 应用 ID（同上） |
| `appSecret` | string | — | 应用密钥（同上；默认所有列表/输出均隐藏） |
| `tokenExpireSeconds` | int | `7200` | 本地 appToken 缓存有效期，允许 `1..=86400` |
| `defaultEnv` | string | — | 未显式指定且无法从工作区判断时使用的默认环境 id |
| `threads` | int | `0` | 并发数，允许 `0..=64`；`0` 表示自动（可用核数，限制在 1..=8） |
| `httpTimeoutSeconds` | int | `60` | HTTP 超时秒数，允许 `1..=600` |
| `lib_dir` 等 | - | - | `lib_dir` 是**环境级**字段，不在全局配置中 |
| `javaPath` | string | `java` | java 可执行文件（名称或路径） |
| `cfrJar` | string | (内嵌) | 相对路径以 `tool_dir` 为基准；设置后必须指向存在的文件，否则反编译阶段报 `DECOMPILER_UNAVAILABLE` |
| `maxNestedJarDepth` | int | `3` | 嵌套 jar 最大深度，允许 `0..=8`（0 表示完全不展开嵌套 jar） |
| `proxy` | string | — | 全局 HTTP(S) 代理地址（`http://host:port`）；`--proxy` > `COSMIC_PROXY` > 本字段；遵循 `NO_PROXY` |
| `cacert` | string | — | 自定义 CA 证书文件（PEM）；相对路径以 `tool_dir` 为基准；`--cacert` > `COSMIC_CACERT` > 本字段 |

`config.json` 可不存在：`env init/env add/env remove` 与本地元数据（`metadata local`）、纯记账命令（`workspace list/show/add/remove`）等不需要读取全局配置；需要用到登录凭据的命令会在缺失时给出明确错误。

### 3.2 `environments.json`

JSON 数组，每个元素为一个环境记录：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | string | 是 | 环境 id，`^[A-Za-z0-9_-]+$`，全局唯一 |
| `name` | string | 是 | 显示名称 |
| `domain` | string | 是 | 苍穹站点，`http://` 或 `https://`，URL path 必须包含 `/ierp`；保存时去掉末尾 `/`；`http` 且主机不是回环地址时产生 `INSECURE_HTTP` 警告 |
| `tenantid` | string | 是 | 租户 id，`^[A-Za-z0-9_-]+$` |
| `accountId` | string | 是 | 数据中心/账号 ID，`^[A-Za-z0-9_-]+$` |
| `sql_api_url` | string | 否 | SQL API 路径，必须以 `/` 开头且不含空白/换行；配置后才允许执行远程 SQL |
| `user` / `appId` / `appSecret` | string | 可继承 | 应用凭据；空串或 `null` 视为未设置，继承全局 `config.json` |
| `lib_dir` | string | 否 | 待索引的 JAR 目录（`lib init/sync` 必需）；相对路径按 `tool_dir` 解析 |
| `monitor_user` | string | 否 | Monitor 登录用户名（非空白、无换行；`monitor` 命令必需） |
| `monitor_password` | string | 否 | Monitor 登录口令（无换行） |
| `session_cookie_ref` | string | 否 | 会话 Cookie 凭据库引用键（只保存引用键，不保存 Cookie 明文；缺省为 `<env_id>:session`） |
| `session_required` | bool | 否 | 环境声明受 SSO 网关保护（`true` 时缺失/过期会话会提示 `AUTH_SESSION_EXPIRED`，并供 `env doctor`/`env test` 展示） |

校验要点：

- 环境 id 重复 ⇒ `CONFIG_DUPLICATE_ID`（exit 2）。
- 缺失必填字段 ⇒ `CONFIG_MISSING_FIELD`（exit 2）；缺 `tenantid` ⇒ `TENANTID_REQUIRED`（exit 3）。
- 仅当使用外部 `access_token`/`app_token` 或凭据库 `app_token` 之外的默认 `app-secret` 鉴权时，才要求有效凭据包含 `user/appId/appSecret`，否则鉴权阶段报 `CONFIG_MISSING_FIELD`（exit 2）；SSO 网关 + 外部 `app_token` 可省略这些字段。
- `session_cookie_ref` 需为安全引用键（字符集受限，见 `--help`），非法 ⇒ `CONFIG_INVALID_COOKIE_REF`（exit 2）。
- `sql_api_url` 非法 ⇒ `CONFIG_INVALID_SQL_URL`；`domain` 非法 ⇒ `CONFIG_INVALID_DOMAIN`。
- 文件缺失或为空视为空数组；顶层必须是数组。

### 3.3 `workspaces-registry.json`

JSON 数组，元素 `{ "id": "<环境id>", "path": "<本地目录>" }`。`workspace add` 会保存**未 canonicalize 的绝对路径**（相对路径按当时工作目录拼接）；反查时按路径比较（先原始字符串，再规范化路径）。一个环境对应一个工作区，重复 `add` 为覆盖。`workspace remove/scan` 目前为规划命令，需要手工编辑本文件。

### 3.4 环境与工作区的选择顺序

**环境选择**（`--env` / `COSMIC_ENV`）：

1. 命令显式 `--env` 非空 → 使用之（即使同时存在工作区，也不看工作区）；
2. 否则 `COSMIC_ENV` 非空 → 使用之；
3. 否则若提供了 `--workspace` 或 `COSMIC_WORKSPACE`：将其规范化，必须是已存在的目录（否则 `WORKSPACE_NOT_FOUND`），再在 registry 中找 id 属于有效环境且路径匹配的条目：0 个 → `WORKSPACE_NOT_BOUND`，多个 → `WORKSPACE_AMBIGUOUS`；
4. 否则 `config.json` 的 `defaultEnv`（必须指向存在的环境，否则 `ENV_NOT_FOUND`）；
5. 否则若 `environments.json` 只有 1 个环境 → 选中它；
6. 否则 `ENV_NOT_SELECTED`（details 附带可用环境摘要）；环境列表为空 → `ENV_EMPTY`。

**工作区解析**（仅 `lib source` 等项目源码查找需要，`required` 与否由命令决定）：

1. `--workspace` → 2. `COSMIC_WORKSPACE` → 3. registry 中当前环境 id 对应的条目（目录不存在则忽略）。
   显式给出的路径不存在时：需要工作区的场景报 `WORKSPACE_NOT_FOUND`，否则视为未绑定。

> 注意：`metadata form/entity` 等远程元数据命令必须显式提供 `--env` 或 `--workspace`（仅设置 `COSMIC_ENV` 环境变量不算），否则报 `INVALID_ARGUMENT`。`sql query/columns/preset` 走上面的自动选择。

### 3.5 环境变量

| 变量 | 作用 | 优先级/说明 |
| --- | --- | --- |
| `COSMIC_HOME` | 指定 `tool_dir` | 最高（非空时） |
| `COSMIC_CONFIG` | 指定 `config.json` 路径 | `--config` > `COSMIC_CONFIG` > 默认；指定文件必须存在，否则 `CONFIG_NOT_FOUND`（exit 3） |
| `COSMIC_ENV` | 指定环境 id | `--env` > `COSMIC_ENV` > 选择规则 |
| `COSMIC_WORKSPACE` | 指定工作区路径 | `--workspace` > `COSMIC_WORKSPACE` > registry |
| `COSMIC_APP_SECRET` | `env add` 时作为 appSecret 来源 | 优先级：`--app-secret-stdin` > `--app-secret` > 本变量（`--app-secret` 与 `--app-secret-stdin` 互斥；空/纯空白视为未提供） |
| `COSMIC_MONITOR_PASSWORD` | `env add` 时作为 Monitor 口令来源 | 同上（`--monitor-password-stdin` > `--monitor-password` > 本变量） |
| `COSMIC_THREADS` | 覆盖 `threads` | 非空整数，范围 0..=64，非法 ⇒ `CONFIG_INVALID_THREADS`（exit 2） |
| `COSMIC_HTTP_TIMEOUT` | 覆盖 `httpTimeoutSeconds` | 非空整数，范围 1..=600，非法 ⇒ `CONFIG_INVALID_TIMEOUT`（exit 2） |
| `COSMIC_LOG_LEVEL` | 文件日志级别 | `debug/info/warn/error`，默认 `warn`；`--verbose` 强制 debug |
| `COSMIC_SESSION_COOKIE` | 会话 Cookie 字符串 | 优先级低于 `--cookie-file` / `--cookie`，高于加密凭据库缓存 |
| `COSMIC_APP_TOKEN` | 外部 `app_token` | 跳过 `getAppToken.do`；优先级低于 `--app-token`，高于凭据库 `app_token` |
| `COSMIC_ACCESS_TOKEN` | 外部 `access_token`（仅调试） | 跳过登录与令牌换取；必须同时设置 `COSMIC_CONFIRM_ACCESS_TOKEN=1` 或传 `--confirm-access-token` |
| `COSMIC_CONFIRM_ACCESS_TOKEN` | 调试令牌确认开关 | 非空且非 `0` 视为已确认 |
| `COSMIC_NO_PERSIST` | 凭据不落盘开关 | 非空且非 `0` 时等价于 `--no-persist`，仅当前进程内存使用，不写凭据库 |
| `COSMIC_PROXY` | 全局 HTTP(S) 代理地址 | `--proxy` > 本变量 > `config.json` 的 `proxy`；遵循 `NO_PROXY` |
| `COSMIC_CACERT` | 自定义 CA 证书（PEM） | `--cacert` > 本变量 > `config.json` 的 `cacert` |
| `COSMIC_MONITOR_COOKIE` | Monitor 会话 Cookie | 优先级低于 `--monitor-cookie`；提供后跳过 Monitor 登录表单 |
| `COSMIC_MONITOR_CSRF_TOKEN` | Monitor CSRF Token | 优先级低于 `--monitor-csrf-token` |

---

## 4. 通用约定（输出、退出码、日志、重试）

### 4.1 输出信封

stdout 默认输出**单行紧凑 JSON 信封**：

```json
{
  "success": true,
  "data": { "dbRoute": "your_db_route", "sql": "SELECT 1;", "rowCount": 1, "columns": ["..."], "rows": [["1"]], "api": { "errorCode": "0", "message": "", "status": 200 }, "elapsedMs": 120 },
  "error": null,
  "execution": { "command": "sql.query", "requestId": "…", "durationMs": 125, "toolVersion": "0.1.0", "env": "prod" }
}
```

失败时：

```json
{
  "success": false,
  "data": {},
  "error": {
    "code": "SQL_REJECTED",
    "message": "禁止的 SQL 关键字：DELETE",
    "details": { "reason": "DML_KEYWORD", "keyword": "DELETE", "position": 0 },
    "hint": "仅允许只读 SELECT/WITH 查询，且需要明确列清单（参考 sql columns）。"
  },
  "execution": { "command": "sql.query", "requestId": "…", "durationMs": 8, "toolVersion": "0.1.0", "env": "prod" }
}
```

| 字段 | 说明 |
| --- | --- |
| `success` | 是否成功；部分成功（退出码 8）时 `success` 仍为 `true` |
| `data` | 成功数据（失败时为 `{}`）；警告**不**写入 `data`，只走 stderr/日志 |
| `error` | 失败时为 `{ code, message, details, hint }`；成功时为 `null` |
| `execution` | 本次调用元信息：`command`、`requestId`、`durationMs`、`toolVersion`、`env`（未涉及环境时为 `null`） |
| `error.details` | 至少为 `{}`；HTTP 类错误附带 `endpoint`/`httpStatus` 等排障字段 |

**原始输出例外**：`metadata form|entity|local --format xml` 不包信封——未指定 `--output` 时原始 XML 字节直接写 stdout；指定 `--output` 时见 4.4。

### 4.2 退出码

| 退出码 | 含义 | 典型错误码 |
| --- | --- | --- |
| `0` | 成功（可能伴随警告） | — |
| `1` | 内部错误/未归类 | `INTERNAL_ERROR` |
| `2` | 参数/配置格式/用法错误 | `CONFIG_INVALID_*`、`INVALID_ARGUMENT`、`SQL_INPUT_CONFLICT`、`SQL_INPUT_REQUIRED`、`DB_ROUTE_REQUIRED`、`INVALID_DB_ROUTE`、`FORMAT_CONFLICT`、`COMMAND_NOT_IMPLEMENTED`、`CONFIG_DUPLICATE_ID` |
| `3` | 配置/环境/认证/会话/资源前置条件不满足 | `CONFIG_NOT_FOUND`、`ENV_NOT_FOUND/EMPTY/NOT_SELECTED`、`WORKSPACE_*`、`AUTH_*`（含 `AUTH_SSO_REDIRECT`、`AUTH_SESSION_EXPIRED`、`AUTH_TOKEN_EXPIRED`、`AUTH_COOKIE_EXPIRED` 等）、`MONITOR_AUTH_FAILED/CAPTCHA_REQUIRED/SESSION_EXPIRED/SSO_REDIRECT/...`、`SQL_API_URL_MISSING`、`LIB_DIR_MISSING`、`LIB_DB_EXISTS/NOT_INITIALIZED/SCHEMA_MISMATCH`、`DECOMPILER_UNAVAILABLE` |
| `4` | HTTP/MySQL 远端接口失败 | `HTTP_*`、`METADATA_API_ERROR`、`SQL_API_UNAVAILABLE/ERROR`、`SQL_EXECUTION_FAILED`、`SQL_PERMISSION_DENIED`、`MONITOR_QUERY_FAILED`、`MONITOR_KEYWORD_FALLBACK_FAILED` |
| `5` | 响应/本地文件格式不符合预期 | `RESPONSE_INVALID_JSON/XML`、`LOCAL_FILE_READ_FAILED`、`AMBIGUOUS_LOCAL_METADATA`、`APP_METADATA_UNSUPPORTED`、`SQL_RESPONSE_INVALID`、`MONITOR_RESPONSE_INVALID/SESSION_IO_FAILED`、`AUTH_STORE_READ_FAILED/WRITE_FAILED`、`JAR_READ_FAILED`、`DECOMPILE_FAILED`、`DB_WRITE_FAILED`、`OUTPUT_WRITE_FAILED` |
| `6` | 未找到/存在歧义 | `METADATA_NOT_FOUND`、`CLASS_NOT_FOUND`、`LIB_CLASS_NOT_FOUND/AMBIGUOUS`、`LIB_SOURCE_NOT_FOUND`、`JAR_NOT_FOUND/AMBIGUOUS`、`SOURCE_NOT_FOUND` |
| `7` | SQL 被拒 | `SQL_REJECTED`（本地守卫/服务端 KSQL 拒绝）、`SQL_PLACEHOLDER_NOT_SUPPORTED` |
| `8` | 部分成功（带警告） | `PARTIAL_SUCCESS`（如 `lib init/sync` 有跳过的 jar） |
| `9` | 执行超时/取消 | `DECOMPILE_TIMEOUT`、`CANCELLED` |
| `130` | 用户中断（Ctrl-C） | — |

环境变量或 `--config` 相关的 `CONFIG_*` 错误的退出码与上表一致：格式错误 2，文件不存在 3，写入失败 3。

### 4.3 警告与日志

- **stdout**：只写结果信封（或原始 XML）。
- **stderr**：逐行 NDJSON 事件：
  - `{"type":"progress","stage":"...","current":1,"total":10,"jar":"..."}`（仅进度事件）
  - `{"type":"warning","code":"...","message":"...","path":"...","details":{...}}`
  - `{"type":"debug","stage":"...","message":"..."}`（仅 `--verbose`）
- **日志文件**：`<tool_dir>/logs/cosmic.log`，默认级别 `warn`；`--verbose` 时强制 `debug`。日志包含调用摘要与脱敏后的调试信息（`appSecret`、`password`、`monitor_password`、Authorization/Cookie、token 等字段值统一脱敏为 `***`，长文本截断）。
- `--quiet` / `--no-progress`：抑制 **progress** 事件，不抑制 warning 与 error 输出；仍会写日志。
- 多线程/并发场景下 stderr 输出逐行原子。

常见警告码：

| 警告码 | 触发场景 |
| --- | --- |
| `INSECURE_HTTP` | 环境 `domain` 为 `http://` 且非回环主机 |
| `SQL_ROWS_TRUNCATED` | 服务端返回行数超过 `--max-rows`，本地已截断（details：`returned`,`total`） |
| `SQL_RETRY` | 可重试错误触发重试（details：`attempt`,`maxAttempts`,`errorCode`） |
| `AMBIGUOUS_PROJECT_SOURCE` | `lib source` 在项目源码目录中发现多个同后缀源文件，已选最短路径 |
| `PARTIAL_SUCCESS` | `lib init/sync` 有跳过/读取失败的 JAR；退出码为 8 |
| `SQL_API_URL_MISSING` | `env test` 时环境未配置 `sql_api_url`，SQL 步骤被跳过（不会失败） |
| `AUTH_COOKIE_EXPIRING` | 导入的会话 Cookie 在 24 小时内过期（仍会写入凭据库，建议重新登录浏览器后重新导入） |
| `AUTH_COOKIE_FILE_PLAINTEXT` | 使用 `--cookie-file` 以明文文件提供 Cookie，提醒限制权限并在使用后清理 |
| `JAR_NOT_FOUND` 等 | lib 扫描/摘要类告警（details 中含具体路径） |

### 4.4 `--output` 与 `--output-summary`

| 命令类型 | 未指定 `--output` | 指定 `--output file`（无 `--output-summary`） | 指定 `--output file --output-summary` |
| --- | --- | --- | --- |
| 普通 JSON 命令（成功） | stdout：单行信封 | 完整信封（pretty）写入文件；stdout：同一完整信封 | 完整信封（pretty）写入文件；stdout：`data` 替换为 `{"output":"<绝对路径>","bytes":N,"format":"json"}` 的精简信封 |
| `metadata ... --format xml`（成功） | stdout：原始 XML 字节 | 原始 XML 写入文件；stdout：`data` 为 `{"output":...,"bytes":N,"format":"xml"}` 的成功信封（`--output-summary` 对此无额外影响） | 同上 |
| 任意命令（失败） | stdout：错误信封 | 错误信封同时写入文件（pretty）并打印到 stdout | 同左 |

补充：

- `--output` 指向的文件父目录不存在时会自动创建；写入失败返回 `OUTPUT_WRITE_FAILED`（exit 5）。
- `output` 字段始终是绝对路径。
- `--output-summary` 在没有 `--output` 时无效果。
- 错误信封总是完整打印到 stdout，即使指定了 `--output-summary`。

### 4.5 通用选项

| 选项 | 全局 | 说明 |
| --- | --- | --- |
| `--env <ID>` | 全局 | 指定环境；部分命令要求显式提供（见各命令） |
| `--workspace <PATH>` | 全局 | 指定工作区路径（必须为目录） |
| `--config <FILE>` | 全局 | 指定 `config.json` 路径（必须存在） |
| `--output <FILE>` | 全局 | 把结果写入文件（见 4.4） |
| `--output-summary` | 全局 | `--output` + JSON 时 stdout 只打摘要信封 |
| `--verbose` | 全局 | 打开 debug 级 stderr 调试事件与文件日志 debug；可查看重试/请求摘要（不含敏感值） |
| `--quiet` / `--no-progress` | 全局 | 抑制 progress 事件 |
| `--show-secrets` | `env show` | 显式输出 `appSecret` 与 `monitor_password`（`env list` 不支持） |
| `--cookie <COOKIE>` | 全局 | 会话 Cookie 头值；优先级低于 `--cookie-file`，高于 `COSMIC_SESSION_COOKIE` 与凭据库缓存 |
| `--cookie-file <FILE>` | 全局 | 从文本文件读取会话 Cookie；产生 `AUTH_COOKIE_FILE_PLAINTEXT` 明文告警 |
| `--app-token <TOKEN>` | 全局 | 外部第三方 `app_token`，跳过 `getAppToken.do` |
| `--access-token <TOKEN>` / `--confirm-access-token` | 全局 | 调试用外部 `access_token`（跳过登录与换取），须显式确认；不用于常规运行 |
| `--no-persist` | 全局 | 仅本次进程内存使用凭据，不写入凭据库 |
| `--proxy <URL>` / `--cacert <FILE>` | 全局 | 代理与自定义 CA 证书（PEM）；分别覆盖 `COSMIC_PROXY` / `COSMIC_CACERT` 与配置文件 |
| `--monitor-cookie <COOKIE>` / `--monitor-csrf-token <TOKEN>` | 全局 | 外部 Monitor 会话凭据，跳过 Monitor 登录表单；优先级高于 `COSMIC_MONITOR_*` |

### 4.6 重试

`sql query`、`sql columns`、`sql preset` 三个子命令支持对**可重试错误**重试（`metadata` 与 `monitor` 不提供 `--retry`）：

- 仅当错误 `details.retryable == true` 时重试（例如 `SQL_API_UNAVAILABLE`、HTTP 429、HTTP 5xx、网络超时）；
- `--retry N`：默认 `1`，上限 `5`（超出按 5 处理）；`0` 关闭重试；
- 退避：第 attempt 次重试等待 `300ms × 2^(attempt-1)`（attempt-1 上限 4）+ 随机抖动 `0..199ms`；
- 每次重试前在 stderr 输出 `SQL_RETRY` 警告（details：`attempt`、`maxAttempts`、`errorCode`）。

---

## 5. 命令参考

### 5.1 env 环境配置

#### `env init`

创建缺失的配置骨架文件，不覆盖已有文件。

```powershell
cosmic-dev-tool env init
```

- 输出 `data: {}`。
- 不要求 `config.json` 已存在，不访问网络。

#### `env list`

```powershell
cosmic-dev-tool env list
```

- 输出 `data: { "environments": [ ... ] }`（默认环境不单独有顶层字段，而是体现在每个元素的 `default` 标记上）。
- `environments` 为 `environments.json` 原始字段（未知字段保留，`null` 字段省略），但**始终剔除** `appSecret`、`monitor_password` 与任何 `app_token`/`access_token`/`cookie`/`session_cookie`/`monitor_cookie`/`monitor_csrf_token` 字段，并附加 `"default": true|false` 标记是否为默认环境。若环境有效凭据完全继承自全局，其 `user/appId` 也可能不出现。
- 注意：`monitor_user`、`sql_api_url`、`domain` 等非密钥字段照常输出。

#### `env show --id <ID>`

```powershell
cosmic-dev-tool env show --id prod
cosmic-dev-tool env show --id prod --show-secrets
```

- 默认输出环境原始字段（剔除密钥与任何 cookie/token 字段）并附加生效字段：`proxy`（脱敏，如 `http://***@host:port`）、`cacert`、`session_required`、`session_cookie_ref`；`--show-secrets` 仅额外输出 `appSecret` 与 `monitor_password`，凭据库中的 Cookie/令牌永不回显。
- 未找到 ⇒ `ENV_NOT_FOUND`（exit 3）。

#### `env add`

新增或更新环境，保存前做在线验证。

| 参数 | 必填 | 说明 |
| --- | --- | --- |
| `--id` | 是 | 环境 id |
| `--name` | 是 | 名称 |
| `--domain` | 是 | 站点 `https://...`（path 含 `/ierp`） |
| `--account-id` | 是 | 数据中心/账号 id |
| `--tenantid` | 是 | 租户 id |
| `--sql-api-url` | 否 | SQL API 路径 |
| `--user` / `--app-id` | 否 | 应用凭据；省略则继承全局 |
| `--app-secret` / `--app-secret-stdin` | 否 | 显式密钥（两者互斥），或从 stdin 读取到 EOF 后去除首尾空白；优先级 `--app-secret-stdin` > `--app-secret` > `COSMIC_APP_SECRET`；省略且无环境变量时不写入该字段（运行时可按 3.2 继承全局） |
| `--lib-dir` | 否 | JAR 目录 |
| `--monitor-user` | 否 | Monitor 用户名 |
| `--monitor-password` / `--monitor-password-stdin` | 否 | Monitor 口令（两者互斥）或从 stdin 读取到 EOF 后去除首尾空白；优先级同 appSecret |
| `--session-cookie-ref <REF>` | 否 | 会话 Cookie 凭据库引用键（缺省 `<env_id>:session`），只保存引用不保存 Cookie 值 |
| `--session-required` | 否 | 标记环境预期受 SSO 网关保护；缺/过期会话时给出 `AUTH_SESSION_EXPIRED` |
| `--set-default` | 否 | 同时写入 `config.json` 的 `defaultEnv` |

> 提示：`env add` 会按本次参数**重建整条环境记录**并覆盖同 id 的旧记录（未给出的可选字段会变为空，不保留旧值）。因此更新某个字段时需要把其它要保留的字段一并传入；`--set-default` 只更新 `config.json` 的 `defaultEnv`，不会清除其它全局字段。密钥优先用 `-stdin` 或环境变量，避免进入命令历史。

**行为**：

1. 校验参数与从全局继承后的有效凭据（见 3.2；使用外部 `--app-token`/`--access-token` 时可不配置 `user/appId/appSecret`，仅需 `accountId`）；
2. 走统一鉴权会话：按优先级选择外部令牌 / 会话 Cookie / `appId + appSecret` 获取 appToken → accessToken → 获取 `pc_devportal_main` 元数据 → 若配置了 `sql_api_url` 则以 `SELECT 1` 验证 SQL 通道；SSO 网关环境需在本次命令同时携带 `--cookie` / `--cookie-file` / `COSMIC_SESSION_COOKIE` 或 `--app-token`（全局选项），否则会被网关 302 拦截报 `AUTH_SSO_REDIRECT`；
3. 全部成功后才写 `environments.json`（及其同目录的 registry/`config.json`）；失败不落盘；
4. 校验警告（如 `INSECURE_HTTP`）在验证前输出到 stderr（`type:"warning"`），不写入结果 `data`。

**输出**：`data: { "env": "<id>", "saved": true }`（`execution.env` 为环境 id）。

#### `env test --id <ID>`

```powershell
cosmic-dev-tool env test --id prod
```

- 依次执行应用登录、metadata 表单获取、SQL（若配置了 `sql_api_url`，否则输出 `SQL_API_URL_MISSING` 警告并跳过）。
- 鉴权失败时不再笼统报 `AUTH_APP_TOKEN_FAILED`：外部 3xx 重定向到 IdP 主机（或 `session_required` 环境缺/过期会话）返回独立的 `AUTH_SSO_REDIRECT` / `AUTH_SESSION_EXPIRED`（exit 3，details 含 `stage`、`idp_host`、`redirect_url` 等），外部令牌过期返回 `AUTH_TOKEN_EXPIRED`。
- 输出 `data: { "env": "prod", "appToken": "ok", "accessToken": "ok", "metadata": "ok", "sql": "ok" | "skipped", "auth": <AuthDescription> }`；`--verbose` 时 `auth.trace` 给出逐阶段鉴权链路（提供方、是否带会话 Cookie、收到的重定向等，Cookie/令牌全部脱敏）。

#### `env doctor [--env <ID>]`

```powershell
cosmic-dev-tool env doctor --env prod
```

自助诊断输出 `data: { env, ok, checks: [{ name, status, detail, 可选 code/hint }], gatewaySso, authProvider, auth?: <AuthDescription>, trace?: [...] }`：

- `checks` 按顺序覆盖：`config`（配置加载）→ `proxy`（配置代理时）或 `dns`（域名解析，检查的是实际探测主机）→ `tcp`（5 秒超时连接）→ `tls`（HTTPS 时发起 `GET domain/` 校验证书链与 TLS 握手；非 HTTPS 为 `skipped`）→ `gateway`（是否声明受 SSO 网关保护）→ `auth`（统一鉴权初始化与提供方）→ `metadata`（能否获取 `pc_devportal_main` 表单；不验证 SQL）；
- 配置代理时，`dns`/`tcp`/`tls` 均针对代理主机，且不直连目标站点；`env doctor` 不发起应用登录之外的 SQL 查询；
- 任一检查失败或 `auth` 初始化失败时 `data.ok=false`，失败项包含 `code`（`auth`/`metadata`/`tls`）与可用的 `hint`；命令本身仍返回结构化诊断报告（退出码 0），脚本请判断 `data.ok`；
- `trace` 为鉴权链路的脱敏阶段记录，含身份提供方（provider）与重定向识别结果，可用于排查 SSO 网关/代理/CA 问题。

#### `env remove` / `env default`（规划中）

`env remove --id <ID>` 与 `env default --id <ID>` 均为规划能力：返回 `COMMAND_NOT_IMPLEMENTED`（exit 2）。删除环境请手工编辑 `environments.json`；需要默认环境请 `env add ... --set-default` 或手工修改 `config.json` 的 `defaultEnv`。

### 5.2 workspace 工作区注册表

| 命令 | 说明 | 输出 `data` |
| --- | --- | --- |
| `workspace list` | 列出 registry 原始条目 | `{ "workspaces": [ { "id": "prod", "path": "D:\\..." } ] }` |
| `workspace show --path <PATH>` | 查找某路径绑定的环境；未注册报 `WORKSPACE_NOT_FOUND`（details 含 `path`、`workspaces` 与修复提示） | `{ "workspace": { "id": "prod", "path": "D:\\..." } }` |
| `workspace add --id <ENV> --path <DIR>` | 绑定/覆盖；环境必须存在（否则 `ENV_NOT_FOUND`，提示先 `env add`）；目录必须存在（否则 `WORKSPACE_NOT_FOUND`） | `{ "workspace": { "id": "prod", "path": "<绝对路径>" } }` |

- 相对路径按当前工作目录拼接为绝对路径后保存，不做 canonicalize；registry 中保留未知字段。
- `workspace remove` / `workspace scan`：规划命令，报 `COMMAND_NOT_IMPLEMENTED`，hint 提示手工编辑 `workspaces-registry.json`。
- 这些命令不需要完整配置，也不访问网络。

### 5.3 metadata 元数据

远程元数据 → 统一 JSON 文档（schemaVersion 1）。`metadata` 的三个子命令：

```powershell
cosmic-dev-tool metadata form   --form <FORM_ID>   [--format json|xml] [--summary] [--env <ID> | --workspace <DIR>]
cosmic-dev-tool metadata entity --entity <ENTITY_ID> [--format json|xml] [--summary] [--env <ID> | --workspace <DIR>]
cosmic-dev-tool metadata local  --file <XML_FILE> [--format json|xml] [--summary]
```

参数与约束：

- `--format` 默认 `json`，可选 `xml`。
- `--summary` 与 `--format xml` 同时使用 ⇒ `FORMAT_CONFLICT`（exit 2）。
- 远程 `form`/`entity` **必须显式**给出 `--env` 或 `--workspace`（CLI 参数），否则 `INVALID_ARGUMENT`；`metadata local` 完全离线，不读配置、不要求登录。
- `--output` 行为见 4.4。
- `metadata form` 需要 `form` 标识（`fnumber`/`fname` 或表单标识，按接口规则）；`metadata entity` 的 `--entity` 直接作为实体标识请求实体接口（可接受 `fnumber` 或 `EntityId` 字符串）。

#### `metadata form` 流程

1. 获取表单 XML（`metadata/forms/{form}.xml`）。若 `--format xml`，直接输出/落盘原始字节。
2. 解析 XML 根节点的 `EntityId`（仅支持 `FormMetadata` 根；其它根 ⇒ `UNSUPPORTED_METADATA_ROOT` exit 5；XML 非法 ⇒ `RESPONSE_INVALID_XML`）。
3. 依据 `EntityId` 解析实体标识并获取实体 XML：
   - `EntityId` 符合元数据键字符集（`^[A-Za-z0-9_.-]+$`）时先直接作为实体标识拉取；
   - 直接拉取失败、且 `EntityId` 也是内部 ID（长度≥4，仅 `[0-9A-Za-z/+=]`）、并且配置了 `sql_api_url` 时，通过只读 SQL 反查：
     `SELECT fnumber FROM t_meta_entitydesign WHERE fid = '<EntityId>';`
     取 `fnumber` 后再拉取实体；若反查无结果则回退直接拉取并抛出原始错误；
   - `EntityId` 不像元数据键时：若为内部 ID 且配置了 SQL API，同样走反查；否则直接拉取实体；
   - 反查 SQL 本身失败会直接报错（不会静默回退）。
4. 表单节点与实体节点合并转换为一个统一 JSON 文档（sources 记录表单 XML 与实体 XML`）。
5. `--summary` 时输出摘要。

#### `metadata entity` 流程

直接以 `--entity` 拉取实体 XML，转换统一文档；`--summary` 可选；`--format xml` 输出原始字节（无需解析）。

#### `metadata local` 流程

1. 读取 `--file`（相对路径按当前工作目录解析）；读取失败 ⇒ `LOCAL_FILE_READ_FAILED`（exit 5）。
2. `--format xml`：原样输出文件字节（不解析、不做 UTF-8 校验）。
3. `--format json`：去 BOM 后按 UTF-8 解码（失败 ⇒ `RESPONSE_INVALID_XML`），按根元素分派：
   - `<FormMetadata>` → 表单文档；
   - `<EntityMetadata>` → 实体文档；
   - `<DeployMetadata>` → 部署文档；
   - 其它根元素 ⇒ `CONFIG_INVALID`（exit 2，details 含 `rootTag`）；XML 解析失败 ⇒ `INTERNAL_ERROR`（exit 1）。
4. `--summary` 时输出摘要（结构见下）。

#### 统一 JSON 文档结构（概要）

顶层字段：

| 字段 | 说明 |
| --- | --- |
| `docId` | 文档标识（由来源与角色派生，便于追溯） |
| `meta` | `{ sources[], schemaVersion, truncated, stats, views }`；`sources[]` 记录源文件路径、根标签、角色（如 meta/form/entity/deploy 等） |
| `identity` | 表单/实体/部署的身份信息（标识、名称、key、编号等） |
| `classification` | `{ domain: "form" | "entity" | "deploy", role, views, hasEntityLayer, hasLayout }` 等分类与投影视图标记 |
| `businessObjects[]` | 业务对象层（主实体/单据体/子单据体、字段、操作、权限、规则等）；`storage: { dbRoute, tableName }` 描述落表位置；每个对象带 `id/key/name/kind`、`fieldCount` 等 |
| `pages[]` | 页面/布局层：页面、控件树、控件属性、数据绑定、`page.entityId` 关联 |
| `relations` | 对象引用/关联关系 |
| `extensions` | 扩展/二开信息 |
| `deploy` | 仅部署文档：头信息 + `designs[]`（`role`、`kind`、`design`、`document`） |

- 完整规范、字段语义与示例见 `design/元数据统一JSON结构设计.md` 与 `design/samples/unified-metadata-sample.json`。
- 业务对象层不做扁平化；表结构/字段的 `storage.dbRoute`、`tableName` 直接用于拼接 `sql columns` / `sql query` 参数。
- 输出规模较大时文档会标记 `meta.truncated`（若发生截断）。

#### `--summary` 摘要结构

摘要保留：

- `docId`、`meta.schemaVersion`、`meta.stats`、`meta.views`；
- 完整的 `identity`、`classification`；
- `businessObjects[]` 概要：每个对象仅 `id/key/name/kind`、`storage`、`fieldCount`，以及 `entries[]{ key, name, kind, tableName, fieldCount }`；
- 部署文档：`deploy.designs[]` 仅保留角色、标识、模型类型与子文档的业务对象概要。

摘要**不含**完整字段/操作/权限/控件树/`pages` 明细，适合先看结构再按需取全量。

#### 元数据典型错误

| 错误码 | 退出码 | 场景 |
| --- | --- | --- |
| `INVALID_ARGUMENT` | 2 | 远程命令未显式给出 `--env`/`--workspace` |
| `FORMAT_CONFLICT` | 2 | `--summary` 与 `--format xml` 同用 |
| `CONFIG_INVALID` | 2 | `metadata local` 的 XML 根元素不受支持（details.rootTag，可用 `--format xml` 原样读取） |
| `LOCAL_FILE_READ_FAILED` | 5 | 本地文件不存在/不可读 |
| `RESPONSE_INVALID_XML` | 5 | 远程响应或本地 JSON 解析时 XML 非法/非 UTF-8 |
| `UNSUPPORTED_METADATA_ROOT` | 5 | 表单根元素不是 `FormMetadata` |
| `METADATA_NOT_FOUND` | 6 | 表单 XML 缺少 `EntityId`，或实体查不到（hint 建议 `--format xml` 查看原始内容） |
| `METADATA_API_ERROR` | 4 | 元数据接口返回业务失败（HTTP 层错误另见 `HTTP_*`） |

> 元数据接口的业务失败不会返回部分文档；需要排查原始内容时加 `--format xml`。

### 5.4 sql 只读查询

所有远程 SQL 命令共用前置条件：

- 环境已配置 `sql_api_url`，否则 `SQL_API_URL_MISSING`（exit 3）；
- 应用凭据有效（AppToken + AccessToken，`KERPSESSIONID{tenantid}` cookie）；
- SQL 通过本地只读守卫 `guard_read_only`；`--db-route` 必须符合 `^[A-Za-z0-9_.-]+$`。

#### 5.4.1 只读守卫规则（`sql query` / `columns` / `preset` 生成的 SQL 同样校验）

- 跳过字符串字面量与 `--`、`/* */` 注释中的内容；未闭合注释/字符串 ⇒ `SQL_REJECTED`；
- 首个关键字必须是 `SELECT` 或 `WITH`；
- 禁止 DML：`INSERT/UPDATE/DELETE/MERGE/UPSERT`；
- 禁止 DDL：`CREATE/ALTER/DROP/TRUNCATE/RENAME`；
- 禁止权限/过程/会话类：`GRANT/REVOKE/CALL/EXEC/EXECUTE/DECLARE/SET/USE`；
- 禁止导出/文件类：`INTO/OUTFILE/DUMPFILE/LOAD_FILE/OPENROWSET/OPENQUERY/BULK`；
- 禁止延时函数：`WAITFOR/SLEEP/BENCHMARK`；
- 禁止 `sp_` / `xp_` 前缀的过程调用；
- 禁止 `FOR UPDATE`、`FOR SHARE`、`LOCK IN SHARE MODE`；
- 禁止 `SELECT *`（含 `SELECT DISTINCT *`、`t.*`、选择列表中的 `, *`；`COUNT(*)` 不算）；
- 禁止占位符 `?`（⇒ `SQL_PLACEHOLDER_NOT_SUPPORTED`）与多语句（分号后仍有非分号 token；末尾单个分号可保留）；
- 其他非 SELECT 首关键字（`SHOW/DESC/DESCRIBE/EXPLAIN` 等）⇒ `SQL_REJECTED`。

> 守卫是**关键字级**防护，不能替代数据库侧只读账号权限；请始终使用只读数据源与最小权限账号。

`SQL_REJECTED` 的 `details` 形如 `{ "reason": "DML_KEYWORD", "keyword": "DELETE", "position": 0 }`；`reason` 取值：`DML_KEYWORD`、`DDL_KEYWORD`、`PRIVILEGE_KEYWORD`、`PROCEDURE_KEYWORD`、`NON_SELECT_KEYWORD`、`FILE_KEYWORD`、`DELAY_FUNCTION`、`SELECT_STAR`、`LOCK_CLAUSE`、`MULTI_STATEMENT`、`PLACEHOLDER`、`UNTERMINATED_*` 等。

#### 5.4.2 `sql query`

```powershell
cosmic-dev-tool sql query --db-route "your_db_route" --sql "SELECT id, name FROM t_demo LIMIT 10;"
cosmic-dev-tool sql query --db-route "your_db_route" --file .\query.sql --max-rows 100
cosmic-dev-tool sql query --db-route "your_db_route" --sql "SELECT 1;" --dry-run
```

| 参数 | 说明 |
| --- | --- |
| `--db-route` | 必填；数据源路由 |
| `--sql <SQL>` 或 `--file <FILE>` | 二选一；`--file` 相对当前工作目录；读失败/非 UTF-8 ⇒ `SQL_FILE_READ_FAILED`（exit 2）；冲突 ⇒ `SQL_INPUT_CONFLICT`，都缺 ⇒ `SQL_INPUT_REQUIRED` |
| `--max-rows <N>` | 可选；正整数（0 ⇒ `INVALID_ARGUMENT`）；对服务端返回行做本地截断 |
| `--dry-run` | 只做参数校验与本地只读守卫，**不加载配置、不发 HTTP**，返回 `{ allowed: true, normalizedFirstKeyword: "SELECT" | "WITH", dbRoute }` |
| `--retry <N>` | 可重试错误的重试次数，默认 1，上限 5 |

- 校验顺序：`--max-rows` 合法性 → 读取/检查 SQL 输入 → `--db-route` 合法性 → 只读守卫 → `--dry-run` 返回或继续远程流程。
- 远程结果若行数 > `--max-rows`：本地截断 `rows`、`rowCount` 改为实际返回条数，`data` 增加 `"truncated": true`、`"totalRowCount": 原行数`，stderr 输出 `SQL_ROWS_TRUNCATED` 警告。

**输出结构**（`sql query` 与 `sql preset` 结果对象的基础字段）：

```json
{
  "dbRoute": "your_db_route",
  "sql": "SELECT 1;",
  "rowCount": 1,
  "columns": ["1"],
  "rows": [["1"]],
  "api": { "errorCode": "0", "message": "", "status": 200 },
  "elapsedMs": 120
}
```

- `columns` 为列名数组；`rows` 为二维数组（值以字符串/JSON 原样返回，NULL 为 `null`）；
- `api.errorCode` / `message` / `status` 保留服务端原始返回，便于排障；
- 错误对象 `details` 始终包含 `endpoint`、`httpStatus`、`apiErrorCode`、`apiMessage`（过长时截断并附 `apiMessageTruncated: true`）；`message` 取首条有效摘要（≤300 字符），检测到 TraceId 时追加 `(TraceId=...)`。

**SQL 错误分类**：

| 错误码 | 退出码 | details/errorClass | 场景与重试 |
| --- | --- | --- | --- |
| `SQL_API_UNAVAILABLE` | 4 | `errorClass: TRANSIENT`，`retryable: true` | 服务端瞬时不可用（invoker/空 provider/超时/连接拒绝等） |
| `SQL_API_ERROR` | 4 | 路由未配置数据源时 `errorClass: ROUTE_UNAVAILABLE`（不可重试） | 其它 API 错误 |
| `SQL_REJECTED` | 7 | 本地：原因见上；服务端 KSQL 拒绝：`errorClass: SERVER_GUARD`、`origin: server` | 本地或服务端拒绝执行 |
| `SQL_EXECUTION_FAILED` | 4 | `reason: OBJECT_NOT_FOUND`（附 `objectName`）/`COLUMN_NOT_FOUND`（附 `objectName`）/`SYNTAX_ERROR` | 表/列不存在、语法错 |
| `SQL_PERMISSION_DENIED` | 4 | `errorClass: PERMISSION` | 无权限访问对象 |

#### 5.4.3 `sql columns`

```powershell
cosmic-dev-tool sql columns --db-route "your_db_route" --table t_demo
cosmic-dev-tool sql columns --db-route "your_db_route" --table t_demo --dialect oracle --schema cmhk
```

| 参数 | 说明 |
| --- | --- |
| `--db-route` | 必填 |
| `--table` | 必填；安全标识符 `[A-Za-z0-9_$]+`（两端去空白），否则 `INVALID_ARGUMENT`（`reason: INVALID_IDENTIFIER`） |
| `--dialect` | `mysql`（默认）、`oracle`、`postgres`、`sqlserver`、`dm`；解析不区分大小写，支持别名 `my-sql/ora/postgresql/pg/sql-server/mssql/dameng` |
| `--schema` | 可选；安全标识符，空串视为未提供；同表名的安全校验 |
| `--retry` | 默认 1 |

行为与方言差异（工具按方言生成只读列清单 SQL，再走远程查询）：

- **mysql**：查询 `information_schema.COLUMNS`，未给 schema 时用 `DATABASE()`；列含 `COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY, COLUMN_DEFAULT, COLUMN_COMMENT`，按 `ORDINAL_POSITION` 排序；
- **oracle / dm**：表名与 schema 转大写；给 schema 时查 `all_tab_columns` + `all_col_comments`（按 `owner`），未给时查 `user_tab_columns` + `user_col_comments`；按 `COLUMN_ID` 排序；
- **postgres**：表名与 schema 转小写；查 `pg_catalog.pg_class/pg_attribute/pg_type/pg_description`，未给 schema 不加 schema 过滤；按 `attnum` 排序；
- **sqlserver**：查 `INFORMATION_SCHEMA.COLUMNS`；schema 原样匹配，未给时不过滤 schema；按 `ORDINAL_POSITION` 排序。

**输出**：基础 SQL 结果对象 + 附加字段：

```json
{
  "dbRoute": "your_db_route",
  "sql": "SELECT ... FROM information_schema.COLUMNS ...",
  "rowCount": 12,
  "columns": ["COLUMN_NAME", "..."],
  "rows": [["ID", "..."], ["NAME", "..."]],
  "api": { "errorCode": "0", "message": "", "status": 200 },
  "elapsedMs": 150,
  "dialect": "mysql",
  "table": "t_demo",
  "columnCount": 12
}
```

- `schema` 仅在非空时出现；`columnCount` 等于 `rowCount`（列数，不是字段总数）。

#### 5.4.4 `sql preset`

执行苍穹预置查询（例如按名称/编号模糊查元数据标识）。

```powershell
cosmic-dev-tool sql preset --type getMetaInfoByNumberOrNameLike --keyword "t_demo"
```

| 参数 | 说明 |
| --- | --- |
| `--type` | 必填；预置类型名，例如 `getMetaInfoByNumberOrNameLike` |
| `--keyword` | 必填；关键字（两端空白会 trim；空值报 `INVALID_ARGUMENT`） |
| `--retry` | 默认 1 |

**输出**：`{ presetType, keyword, rowCount, columns, rows, api, elapsedMs }`（结果行通常包含 `fid/fname/fnumber/fmodeltype` 等，具体由服务端预置决定）。

### 5.5 lib JAR 索引与源码

本地 SQLite 索引默认位于 `<tool_dir>/db/{env_id}-lib.db`；索引目录来自环境的 `lib_dir`（相对路径以 `tool_dir` 为基准），未配置或目录不存在 ⇒ `LIB_DIR_MISSING`（exit 3）。`lib` 命令不需要登录（不调用远程接口）。

**扫描规则**：

- 递归发现 `lib_dir` 下的 `*.jar`（跟随符号链接关闭）；跳过目录：`db`、`logs`、`.git`、`target`、`node_modules`、`build`、`out`、`.gradle`（大小写不敏感严格按目录名匹配）；
- 递归展开 JAR 内部嵌套的 `.jar`，相对路径用 `!` 拼接（如 `app.jar!BOOT-INF/lib/inner.jar`），嵌套深度不超过 `maxNestedJarDepth`（默认 3；0 表示不展开嵌套 jar）；
- 跳过模块信息（`module-info.class`）与 `META-INF/versions/` 等版本目录下的类、以及不安全的归档条目名；只索引 `.class`；
- 每个 jar 记录 `relativePath`（相对 `lib_dir`，嵌套用 `!` 连接）、`jarPath`（绝对路径）、`jarName`（顶层为文件名；嵌套为含 `!` 的相对展示名）、`jarId`（由 relativePath 派生的 SHA-256）、`jarSha256`、`nestedDepth`、`updateTime`、`catalog` 等；
- 同一全限定类名在多个 jar 中出现时去重：优先更新 `updateTime`（jar 修改时间），再优先非 `-sources.jar`，再取相对路径字典序最小者；被遮蔽类不重复计数；
- 读到损坏/无法打开的 jar 时计入 `skippedJarCount`，不中断整体扫描。

`lib init`/`lib sync` 若 `skippedJarCount > 0`，向 stderr 输出一条 `PARTIAL_SUCCESS` 警告（`type:"warning"`），结果仍为 `success: true`，退出码为 **8**。

#### 5.5.1 `lib init`

```powershell
cosmic-dev-tool lib init --env prod
cosmic-dev-tool lib init --env prod --force   # 删除并重建索引库
```

- 索引库已存在且未传 `--force` ⇒ `LIB_DB_EXISTS`（exit 3），避免误覆盖；
- `--force` 删除旧库并全量重建（已缓存的源码/反编译结果清空）；
- 没有任何 jar 时给出 `JAR_NOT_FOUND` 警告，仍可建空库（`jarCount = 0`）。

**输出 `data`**：

```json
{
  "dbPath": "<tool_dir>/db/prod-lib.db",
  "env": "prod",
  "rootPath": "<lib_dir 绝对路径>",
  "jarCount": 10,
  "classCount": 12345,
  "nestedJarCount": 2,
  "skippedJarCount": 0,
  "durationMs": 850
}
```

`jarCount` 包含嵌套 jar；`nestedJarCount` 只计嵌套 jar；`classCount` 为去重后的类数。

#### 5.5.2 `lib sync`

```powershell
cosmic-dev-tool lib sync --env prod
cosmic-dev-tool lib sync --env prod --preview
```

- 索引库不存在 ⇒ `LIB_DB_NOT_INITIALIZED`（exit 3，hint：先 `lib init`）；
- 按 `relativePath` + SHA-256 对比：新增、更新、删除、未变化；更新/删除的 jar 对应类清掉并失效对应源码/反编译缓存；
- `--preview`：只计算差异，不写库、不失效缓存（`cacheInvalidated: 0`，`classCount` 为变更后候选类总数）；有跳过 jar 时不产生部分成功退出码。

**输出 `data`**：

```json
{
  "added": 1, "updated": 2, "removed": 0, "unchanged": 7,
  "addedJars": ["a.jar"], "updatedJars": ["b.jar"], "removedJars": [],
  "jarList": [
    { "catalog": "", "jarName": "a.jar", "sha256": "…", "oldSha256": null, "updateTime": "2026-12-27T03:00:00Z" },
    { "catalog": "lib", "jarName": "b.jar", "sha256": "…", "oldSha256": "旧sha256", "updateTime": "2026-12-27T03:00:00Z" },
    { "catalog": "", "jarName": "c.jar", "sha256": null, "oldSha256": "旧sha256", "updateTime": null }
  ],
  "classCount": 12300,
  "cacheInvalidated": 12,
  "preview": false,
  "skippedJarCount": 0,
  "durationMs": 420
}
```

`jarList` 列出发生变化的 jar（新增：`sha256` 有值、`oldSha256` 为 null；更新：两者都有值；删除：`sha256` 为 null、`oldSha256` 有值、`updateTime` 为 null），按 `catalog`、`jarName` 等排序；`catalog` 为顶层 jar 相对 `lib_dir` 的所在目录（位于根目录时为空串）；`updateTime` 为 UTC RFC-3339 时间字符串或 null；`cacheInvalidated` 为失效的源码/反编译缓存条数。

#### 5.5.3 `lib find`

```powershell
cosmic-dev-tool lib find --class "kd.bos.entity.MainEntityType" --env prod
cosmic-dev-tool lib find --class "MainEntityType" --env prod
cosmic-dev-tool lib find --class "MainEntityType" --package "kd.bos.entity" --jar-name "bos-entity.jar" --env prod
```

| 参数 | 说明 |
| --- | --- |
| `--class` | 必填；含 `.` 时按全限定类名精确查找，不含 `.` 时按简单类名查找（FQCN 或简单类名，两端 trim；空值报 `INVALID_ARGUMENT`） |
| `--package` | 可选；包名精确过滤（两端 trim 后为空视为未提供） |
| `--jar-name` | 可选；jar 的 `jarName` 字段精确过滤 |

- 结果按 `className`、`jarName` 排序；多于 1 条时 `ambiguous: true`（不会自动挑选，需要调用方结合 `--package`/`--jar-name` 消歧）。
- 无匹配 ⇒ `LIB_CLASS_NOT_FOUND`（exit 6，details 含过滤条件或 class，hint 提示 `lib init/sync`）。
- 索引库不存在 ⇒ `LIB_DB_NOT_INITIALIZED`；schema 不匹配 ⇒ `LIB_DB_SCHEMA_MISMATCH`。

**输出 `data`**：

```json
{
  "matches": [
    {
      "className": "kd.bos.entity.MainEntityType",
      "simpleName": "MainEntityType",
      "packageName": "kd.bos.entity",
      "jarId": "…",
      "jarName": "bos-entity.jar",
      "jarPath": "D:\\…\\lib\\bos-entity.jar",
      "relativePath": "bos-entity.jar",
      "jarSha256": "…",
      "nestedDepth": 0,
      "classEntry": "kd/bos/entity/MainEntityType.class",
      "sourceStatus": "sources_jar_present",
      "projectSourcePath": null
    }
  ],
  "ambiguous": false
}
```

`sourceStatus` 取值：`project`（已匹配到项目源码）、`cache`（缓存中有源码/反编译结果）、`sources_jar_present`（同 jar 或同构件存在 `-sources.jar`）、`decompile`（需反编译，且默认 java 可用）。`projectSourcePath` 在未匹配时为 `null`。

#### 5.5.4 `lib source`

```powershell
cosmic-dev-tool lib source --class "kd.bos.entity.MainEntityType" --env prod
cosmic-dev-tool lib source --class "MainEntityType" --jar-name "bos-entity.jar" --env prod
cosmic-dev-tool lib source --class "MainEntityType" --jar-id "<jarId>" --force --env prod
```

| 参数 | 说明 |
| --- | --- |
| `--class` | 必填；类全限定名（也接受简单名，按索引查找） |
| `--jar-id` / `--jar-name` | 可选消歧；二者互斥（同传 `INVALID_ARGUMENT`）；`--jar-id` 不存在 ⇒ `JAR_NOT_FOUND`；`--jar-name` 优先按 `relativePath` 精确匹配，否则按 `jarName` 匹配（0 个 ⇒ `JAR_NOT_FOUND`，多个 ⇒ `JAR_AMBIGUOUS`） |
| `--force` | 跳过缓存（仍优先使用项目源码），强制重新读取 `sources.jar` 或反编译 |

**源码查找顺序**：

1. **项目源码**（需能解析到工作区，且类有包名）：在工作区内依次尝试 `src/main/java/<相对类路径>.java`、`<相对类路径>.java`，再递归按路径后缀匹配（跳过 `target/build/out/node_modules/.git/db/logs` 等目录；选路径最短者，仍并列取字典序；出现多个候选时警告 `AMBIGUOUS_PROJECT_SOURCE`）；内部类的源文件名去掉 `$...` 后缀；
2. **缓存**（未 `--force` 时）：索引库中已保存的源码/反编译结果；
3. **sources.jar**：若目标 jar 本身是 `-sources.jar` 直接读；否则在同目录寻找同构件前缀的 `*-sources.jar`（或同名同目录的 `-sources` 对应 jar），读取对应 `.java` 条目；
4. **反编译**：读取 class 字节，调用 Java + CFR：
   - 默认使用内嵌 CFR（解压到临时工作目录），`config.json` 的 `cfrJar` 存在时用外部 CFR；两者都不可用 ⇒ `DECOMPILER_UNAVAILABLE`（exit 3）；
   - 命令形态：`java -jar <cfr.jar> <classfile> --outputdir <out> --silent true`；单次超时 120 秒 ⇒ `DECOMPILE_TIMEOUT`（exit 9）；进程失败/无输出 ⇒ `DECOMPILE_FAILED`（exit 5）；
   - 成功后源码写入缓存（下次直接命中缓存）。

- jar 过滤条件下若该 jar 中没有该类 ⇒ `LIB_CLASS_NOT_FOUND`（或 `CLASS_NOT_FOUND`）；找不到任何可返回源码（项目/缓存/sources.jar/反编译都不可得）⇒ `LIB_CLASS_NOT_FOUND` / `SOURCE_NOT_FOUND` / `LIB_SOURCE_NOT_FOUND`（按失败阶段，exit 6）。

**输出 `data`**：

```json
{
  "className": "kd.bos.entity.MainEntityType",
  "packageName": "kd.bos.entity",
  "source": "package kd.bos.entity;\n...",
  "sourceInfo": {
    "sourceType": "cache",
    "jarId": "…",
    "jarName": "bos-entity.jar",
    "jarSha256": "…",
    "classEntry": "kd/bos/entity/MainEntityType.class",
    "sourcePath": null,
    "cached": true,
    "totalLines": 1024,
    "returnedLines": 1024,
    "truncated": false
  }
}
```

`sourceType`：`project` | `cache` | `sources_jar` | `decompile`。`sourcePath` 仅在项目源码时给出文件路径；`cached` 表示命中缓存（项目源/sources.jar/反编译成功后的缓存状态）；当前实现始终返回完整源码（`returnedLines == totalLines`，`truncated == false`）。

### 5.6 monitor 日志监控

Monitor 监控平台（SmartMonitor）日志抓取与分析。基础地址由环境 `domain` 派生：去掉末尾 `/` 后，若已以 `/monitor/eye` 结尾则不再追加，否则追加 `/monitor/eye`。只需 `monitor_user`、`monitor_password`（不需要应用凭据），未配置 ⇒ `MONITOR_CONFIG_MISSING`（exit 3）。用户名/口令格式非法 ⇒ `CONFIG_INVALID_MONITOR_USER` / `CONFIG_INVALID_MONITOR_PASSWORD`（exit 2）。

#### 5.6.1 登录与验证码（`monitor login`）

```powershell
cosmic-dev-tool monitor login --env prod
cosmic-dev-tool monitor login --env prod --force-relogin
# 首次登录若启用验证码：根据提示中的 details.loginId，把识别出的验证码填入：
cosmic-dev-tool monitor login --env prod --captcha "1234" --login-id "<上一步 loginId>"
# 自定义验证码图片保存路径（可选）：
cosmic-dev-tool monitor login --env prod --captcha-image "D:\captcha\prod.jpg"
```

| 参数 | 说明 |
| --- | --- |
| `--force-relogin`（别名 `--force`） | 忽略缓存强制重新登录 |
| `--captcha <CODE>` | 验证码文本 |
| `--login-id <ID>` | 配合 `--captcha`；省略时尝试复用本次 `verifyCode` 返回的 loginId |
| `--captcha-image <FILE>` | 验证码图片保存路径（默认 `<tool_dir>/db/monitor-captcha-{env_id}.jpg`） |
| `--no-ocr` | 兼容旧脚本保留，无实际作用（工具不内置 OCR） |
| `--monitor-cookie <COOKIE>` / `COSMIC_MONITOR_COOKIE` | 外部 Monitor 会话 Cookie（全局选项，优先级 `--monitor-cookie` > 环境变量） |
| `--monitor-csrf-token <TOKEN>` / `COSMIC_MONITOR_CSRF_TOKEN` | 外部 Monitor CSRF Token（全局选项，优先级 `--monitor-csrf-token` > 环境变量） |

外部 Monitor 凭据（通常与浏览器 SSO 会话配套）同时提供时跳过 `verifyCode` 与账号口令登录，直接用于 `/user/info` 校验与查询；若被拒绝返回 `MONITOR_SESSION_EXPIRED`（exit 3）。`monitor` 命令复用统一 `HttpClient`（`--proxy`/`--cacert`、`NO_PROXY`）；Monitor 收到 SSO `302` 时不再报笼统的 `MONITOR_AUTH_FAILED`，而是 `MONITOR_SSO_REDIRECT`（exit 3，details 含 `redirect_url`/`idp_host`，hint 说明与苍穹会话的关系）。

**登录流程**：

1. 读取会话缓存文件 `db/monitor-session-{env_id}-{user哈希前12位}.json`（TTL 1800 秒，绑定环境 + baseURL + 用户名），校验是否过期；缓存默认以 DPAPI/本机密钥加密信封存储，读取到旧版明文缓存时自动迁移为密文；
2. 需要登录时：并发文件锁（拿不到锁 ⇒ `MONITOR_LOGIN_IN_PROGRESS`，exit 3）；`GET verifyCode`；
3. 若服务端要求验证码且未提供 `--captcha`：**保存验证码图片**到上述路径，返回 `MONITOR_CAPTCHA_REQUIRED`（exit 3），`details` 含 `loginId` 与 `captchaImage`（绝对路径）；人工/外部 OCR 识别后带 `--captcha` 与 `--login-id` 重新登录；
4. 获取登录公钥（先 GET 期望 JSON，非 JSON 如返回 XML/页面时回退 POST 表单）；使用 `RSA-OAEP`（SHA-1）加密口令；
5. 提交登录；要求响应 `code == 0` 且获得 `monitor-csrf-token` 与认证 cookie，否则 `MONITOR_AUTH_FAILED`；
6. 原子替换写入会话缓存。

**输出 `data`**：`{ "env": "prod", "monitorUrl": ".../monitor/eye", "username": "u", "sessionReused": true|false, "sessionCached": true|false }`。

#### 5.6.2 `monitor status` / `monitor logout`

```powershell
cosmic-dev-tool monitor status --env prod
cosmic-dev-tool monitor logout --env prod
```

- `status` 输出 `data: { env, monitorUrl, username, cached, expired, valid }`；`cached` 是否有缓存文件，`expired` 是否过期，`valid` 为向服务端校验（`/user/info`，兼容回退 `/hasToken`）是否仍有效。
- `logout` 输出 `data: { env, monitorUrl, username, cleared: true|false }`（清除本地会话缓存；不涉及服务端登出）。

#### 5.6.3 `monitor query`

```powershell
cosmic-dev-tool monitor query --env prod --trace-id "a1b2c3d4"
cosmic-dev-tool monitor query --env prod --keyword "error" --hours 2 --size 1000 --raw 3
cosmic-dev-tool monitor query --env prod --start-time "2026-12-27 10:00:00" --size 500
```

| 参数 | 默认 | 说明 |
| --- | --- | --- |
| `--trace-id`（别名 `--trace`） | — | 链路 ID（trim 后空视为未提供） |
| `--keyword` | — | 关键字（trim 后空视为未提供） |
| `--start-time "YYYY-MM-DD HH:MM:SS"` | — | 起始时间，本地时区 UTC+8；结束时间恒为"当前时刻"；格式要求 `%Y-%m-%d %H:%M:%S`，非法 ⇒ `INVALID_ARGUMENT`；给出后优先于 `--hours` |
| `--hours <N>` | `1.0` | 未给 `--start-time` 时的回溯小时数（可为小数，如 0.5）；需有限且 `> 0`、`<= 1,000,000`；即使同时给出 `--start-time` 也会校验该值 |
| `--size <N>` | `5000` | 服务端返回条数上限；必须 `> 0` |
| `--raw <N>` | `0` | 在结果中附带前 N 条原始日志记录；0 表示不附带；大于结果数时取结果数 |
| `--force-relogin` / `--captcha` / `--login-id` / `--captcha-image` / `--no-ocr` | — | 同 `monitor login`；`query` 会先调用登录流程（必要时） |

**时间窗口计算**：结束时间 = 当前时间；给 `--start-time` 时起始时间 = 解析为 UTC+8 后转 UTC；否则起始时间 = 当前时间 − `--hours`。输出中的 `timeRange.start/end` 为 UTC ISO-8601（如 `2026-12-27T02:00:00.000Z`）。

**服务端查询与降级**：

- 优先请求 `/logQuery`，404 时回退 `/logQuery/query`；
- 响应业务码 `50009/401/403/301` 或 HTTP 401/403/重定向：清除缓存并自动重新登录一次后重试；第二次失败 ⇒ `MONITOR_SESSION_EXPIRED`（exit 3）；
- **关键字降级**：若使用 `--keyword` 查询仅返回 0 条记录，且时间窗口非空，则去掉关键字在同一窗口重新查询一次，再在本地对每条记录的序列化文本做大小写不敏感子串过滤；成功时 `keywordFallback: true`，`serverRecordCount` 为不带关键字的服务端条数，`recordCount` 为本地过滤后条数；若二次查询失败 ⇒ `MONITOR_KEYWORD_FALLBACK_FAILED`（exit 4，details 附带原始与降级两次错误）；
- 原始记录以服务端为准；`records` 仅当 `rawReturned > 0` 时出现，取前 `rawReturned` 条。

**输出 `data`**：

```json
{
  "env": "prod",
  "monitorUrl": "https://.../monitor/eye",
  "username": "u",
  "traceId": "a1b2c3d4",
  "keyword": null,
  "timeRange": { "start": "2026-12-27T02:00:00.000Z", "end": "2026-12-27T03:00:00.000Z" },
  "sessionReused": true,
  "sessionRelogged": false,
  "recordCount": 12,
  "serverRecordCount": 12,
  "keywordFallback": false,
  "rawReturned": 3,
  "records": [ { "...": "原始记录（前 N 条）" } ],
  "analysis": {
    "total": 12,
    "trace_id": "a1b2c3d4",
    "errors": [ { "message": "...", "className": "...", "methodName": "...", "time": "...", "cost": 12 } ],
    "business_errors": [ { "...": "...", "level": "..." } ],
    "sqls": [ { "cost": 230, "datasource": "...", "sql": "...", "time": "..." } ],
    "build_trees": [ { "total": 120, "query": 30, "zip": 10, "size": 1024 } ],
    "context": { "formId": "...", "formName": "...", "opKey": "...", "opMethod": "...", "appId": "...", "userName": "...", "tenantId": "..." },
    "summary": {
      "total_cost_ms": 300, "build_tree_total_ms": 120, "slow_sql_count": 1,
      "db_cost_ms": 230, "redis_count": 2, "redis_ms": 5, "error_count": 1,
      "web_cost_ms": 20, "rpc_cost_ms": 10
    }
  }
}
```

- `analysis` 字段为 snake_case（与统一分析器输出一致）；`sqls` 按耗时降序；`slow_sql_count` 统计单条 SQL 耗时 ≥100ms 的条数；
- `rawReturned` = `min(--raw, 实际记录数)`；`keywordFallback` 为 true 时 `serverRecordCount` 与 `recordCount` 不同（除非全部命中）。

#### 5.6.4 Monitor 常见错误

| 错误码 | 退出码 | 场景 |
| --- | --- | --- |
| `MONITOR_CONFIG_MISSING` | 3 | 环境未配置 `monitor_user` 或 `monitor_password` |
| `CONFIG_INVALID_MONITOR_USER` / `CONFIG_INVALID_MONITOR_PASSWORD` | 2 | 用户名空白/口令含换行等格式问题 |
| `MONITOR_CAPTCHA_REQUIRED` | 3 | 需要验证码；details.loginId + captchaImage（已保存图片） |
| `MONITOR_AUTH_FAILED` | 3 | 登录失败（用户名/口令/验证码错误或未获得 token/cookie） |
| `MONITOR_SSO_REDIRECT` | 3 | Monitor 收到 SSO 重定向（302 等）；details 含 `redirect_url`/`idp_host`，hint 提示配合苍穹会话 Cookie 与 `--monitor-cookie`/`--monitor-csrf-token` |
| `MONITOR_LOGIN_IN_PROGRESS` | 3 | 同一环境会话缓存文件锁被其他进程持有 |
| `MONITOR_SESSION_EXPIRED` | 3 | 重新登录后仍无有效会话（可 `--force-relogin` 重试） |
| `MONITOR_QUERY_FAILED` | 4 | 日志查询接口业务失败（details 含 endpoint/status/api 错误） |
| `MONITOR_KEYWORD_FALLBACK_FAILED` | 4 | 关键字降级后的无关键字查询仍失败 |
| `MONITOR_RESPONSE_INVALID` | 5 | 响应不是预期的 JSON/结构 |
| `MONITOR_SESSION_IO_FAILED` | 5 | 会话缓存文件读写失败 |

### 5.7 规划中命令（planned）

以下子命令当前返回 `COMMAND_NOT_IMPLEMENTED`（exit 2，`details` 含 `command` 与所属 class，hint 说明替代方式）：

- `env remove`、`env default`
- `workspace remove`、`workspace scan`
- `lib methods`、`lib fields`、`lib hierarchy`、`lib references`、`lib annotations`、`lib dependencies`

替代方式见第 6 节与各命令 hint。

### 5.8 auth 会话凭据管理

`auth` 用于管理 SSO 网关/外部令牌场景下的会话凭据，凭据统一存放于 `<tool_dir>/db/auth-credentials.dat`（Windows 使用 DPAPI 加密，非 Windows 使用本机密钥派生流加密 + 0600 权限；外层为 JSON 加密信封，不保存明文 Cookie/令牌）。

凭据优先级（高 → 低）：

| 类型 | 来源顺序 |
| --- | --- |
| 会话 Cookie | `--cookie-file` > `--cookie` > `COSMIC_SESSION_COOKIE` > 凭据库（键为环境 `session_cookie_ref`，缺省 `<env_id>:session`） |
| `app_token` | `--app-token` > `COSMIC_APP_TOKEN` > 凭据库 `app_token` > `getAppToken.do` 自动换取 |
| `access_token` | `--access-token` > `COSMIC_ACCESS_TOKEN`（均须 `--confirm-access-token` 或 `COSMIC_CONFIRM_ACCESS_TOKEN=1`）> 凭据库缓存 > 自动换取 |

外部凭据仅在需要时使用；`--no-persist` / `COSMIC_NO_PERSIST` 使本次进程不写凭据库；通过命令行或环境变量提供的外部令牌不会自动落盘。会话 Cookie 仅注入与当前环境 `domain` 同主机的请求，并按同名覆盖方式合并到已有 `Cookie` 头，不会覆盖工具自带的 `Authorization` 头；重定向到 IdP 等外部主机时不携带苍穹会话 Cookie。

#### `auth status`

```powershell
cosmic-dev-tool auth status --env prod
```

输出 `data`（camelCase）不含任何明文密钥：`env`、`provider`（当前鉴权提供方：`external-token` | `session-cookie` | `app-secret`）、`sessionRequired`、`cookieConfigured`、`cookieSource`、`cookieExpiresAt`、`cookieExpired`、`cookieRemainingSeconds`（若记录了有效期）、`appTokenSource`、`accessTokenSource`、`accessTokenCached`、`accessTokenExpiresAt`、`accessTokenRemainingSeconds`、`proxy`（脱敏）、`cacert`、`credentialKey`、`credentialStorePath`、`credentialStoreError`（凭据库读取失败时）。`cookieExpiresAt`/`accessTokenExpiresAt` 为 Unix 秒；本命令只读取本地状态，不访问网络。

#### `auth clear`

```powershell
cosmic-dev-tool auth clear --env prod
```

删除当前环境 `session_cookie_ref`（缺省 `<env_id>:session`）对应的凭据库条目，返回 `data: { env, removed: true|false, credentialKey }`；不影响 `config/environments.json` 中的非密钥配置。用于注销/轮换会话凭据。

#### `auth import-cookie`

```powershell
# 从浏览器只读提取（Edge/Chrome）指定域名 Cookie
cosmic-dev-tool auth import-cookie --env prod --from-browser edge
cosmic-dev-tool auth import-cookie --env prod --from-browser chrome --domain "your-tenant.example.com"
# 从 stdin 粘贴/管道导入（推荐，避免明文文件）
Get-Content D:\secrets\cookie.txt | cosmic-dev-tool auth import-cookie --env prod --stdin
```

| 参数 | 说明 |
| --- | --- |
| `--stdin` | 从标准输入读取 Cookie 头字符串（与 `--from-browser` 互斥且必须二选一） |
| `--from-browser <edge\|chrome>` | 只读读取本机浏览器 Cookie 数据库并筛选目标域名 Cookie；数据库被占用或无法读取时会报错并提示改用 `--stdin` |
| `--domain <HOST>` | 仅 `--from-browser` 有效，覆盖从环境 `domain` 自动提取的主机名 |
| `--expires-at <UNIX秒>` | 显式指定 Cookie 过期时间；浏览器提取到有效期时取二者较早值 |

行为与输出：导入前校验 Cookie 头合法性（非法/空 ⇒ `AUTH_INVALID_COOKIE`，已过期 ⇒ `AUTH_COOKIE_EXPIRED`，均为 exit 3）；有效期不足 24 小时会发 `AUTH_COOKIE_EXPIRING` 警告（http 警告见 4.3）。成功输出 `data: { env, imported: true, persisted: true|false, cookieCount, cookieNames, credentialKey, source: "browser:edge"|"browser:chrome"|"stdin", expiresAt, expiresSoon, skipped, credentialStorePath }`，其中 `skipped` 为浏览器提取时跳过的不适用 cookie 数；不会回显任何 Cookie 值。导入到当前环境凭据条目，保留已有 `app_token`/`access_token` 字段；`--no-persist` / `COSMIC_NO_PERSIST` 时只校验并返回摘要，不写入凭据库（`persisted: false`）。

---

## 6. 典型工作流

### 6.1 全新接入

```powershell
cosmic-dev-tool env init
cosmic-dev-tool env add --id dev --name "开发环境" --domain "https://dev.example.com" `
  --account-id "<accountId>" --tenantid "<tenantId>" --sql-api-url "/ierp/<...>" `
  --user "<user>" --app-id "<appId>" --app-secret-stdin --set-default
cosmic-dev-tool workspace add --id dev --path "D:\Kingdee\my-project"
cosmic-dev-tool env test --id dev
```

### 6.2 查表结构与只读查询

```powershell
# 1) 先看列（生成/执行方言列清单查询）
cosmic-dev-tool sql columns --db-route "<dbRoute>" --table t_demo --dialect mysql

# 2) 读接口前先 dry-run 验证 SQL 是否符合只读守卫（不发请求）
cosmic-dev-tool sql query --db-route "<dbRoute>" --sql "SELECT fid, fname FROM t_demo;" --dry-run

# 3) 实际查询，限制返回行数
cosmic-dev-tool sql query --db-route "<dbRoute>" --sql "SELECT fid, fname FROM t_demo;" --max-rows 50
```

### 6.3 按名称查元数据

```powershell
# 1) 预置查询拿候选标识（fid/fname/fnumber/fmodeltype）
cosmic-dev-tool sql preset --type getMetaInfoByNumberOrNameLike --keyword "<关键字>"

# 2) 取表单完整统一文档（内部会解析 EntityId 并合并实体）
cosmic-dev-tool metadata form --form "<fnumber 或 fname>" --env dev > form.json

# 3) 只看结构摘要，或取原始 XML 排查
cosmic-dev-tool metadata form --form "<fnumber>" --summary --env dev
cosmic-dev-tool metadata form --form "<fnumber>" --format xml --env dev --output form.xml
```

### 6.4 建 Lib 索引并查类/源码

```powershell
# lib_dir 需配置在环境中（JAR 目录）
cosmic-dev-tool lib init --env dev
cosmic-dev-tool lib find --class "kd.bos.entity.MainEntityType" --env dev
# 同名类多个时用 --package / --jar-name 消歧
cosmic-dev-tool lib find --class "MainEntityType" --jar-name "bos-entity.jar" --env dev
cosmic-dev-tool lib source --class "MainEntityType" --jar-name "bos-entity.jar" --env dev
# 更新 JAR 后增量同步
cosmic-dev-tool lib sync --env dev
```

### 6.5 Monitor 定位慢请求与错误

```powershell
cosmic-dev-tool monitor login --env dev
# 首次需要验证码时：从错误 details 取 loginId，识别保存的验证码图片后：
cosmic-dev-tool monitor login --env dev --captcha "<code>" --login-id "<loginId>"

cosmic-dev-tool monitor query --env dev --trace-id "<traceId>" > log.json
cosmic-dev-tool monitor query --env dev --keyword "<业务关键字>" --hours 2 --size 2000 --raw 2
```

`analysis.summary` 可直接看出 `total_cost_ms`、`db_cost_ms`、`slow_sql_count`、`error_count`、`web_cost_ms`、`rpc_cost_ms`；`analysis.sqls` 按耗时降序定位慢 SQL；`analysis.errors` / `business_errors` 定位异常堆栈入口。

### 6.6 在脚本/AI 工具中使用

- 直接 `JSON.parse` stdout；根据退出码分支（0 成功 / 8 部分成功带警告 / 其他失败）；
- `--output file.json` 保存完整信封，`--output-summary` 时 stdout 仅返回文件摘要，适合长输出落地后再读取；
- 需要原始 XML 时使用 `metadata ... --format xml`；
- 出错时读 `error.code` 与 `error.hint`；`sql` 子命令可直接用 `--retry`，其它命令可依据 `error.details.retryable` 自行决定是否重试。

### 6.7 SSO 网关环境接入与排障

当苍穹环境接入 NUC SSO 网关（`getAppToken.do` 或业务接口被 302 到 `nuc-*.example.com` 等非环境域身份提供方）时，**不需要也不应启动本地 MITM 代理或安装临时根证书**，按以下步骤使用原生能力：

1. **登记环境**：`env add` 会在线验证，首次保存前请在本次命令同时携带会话凭据（`--cookie-file <FILE>` 或已导出的 `--app-token`），并声明 `--session-required`。SSO 环境只配置外部 `app_token` / `access_token` 时可省略 `user/appId/appSecret`，但 `accountId` 仍必需。
2. **提供会话 Cookie**（三选一，优先级从高到低）：`--cookie-file` / `--cookie` > `COSMIC_SESSION_COOKIE` > 加密凭据库。推荐登录浏览器后执行 `auth import-cookie --env <id> --from-browser edge|chrome` 或 `... --stdin` 写入凭据库；工具只注入与当前环境 `domain` 同主机的请求，并合并已有 `Cookie` 头（同名覆盖），保留 `Authorization` 头以同时满足 AI-Tool 第三方 ACL 的双层校验。
3. **或提供外部第三方应用令牌**：`--app-token` / `COSMIC_APP_TOKEN` 跳过 `getAppToken.do`，直接换取/使用 `accessToken`；与浏览器会话 Cookie 联用时由统一鉴权管道合并注入。
4. **验证与排障**：`env doctor --env <id>` 依次检查配置、代理/域名解析、TCP、TLS 证书链、网关声明、鉴权提供方与 metadata 端点；`env test --id <id> --verbose` 展示鉴权 trace（提供方、是否携带会话 Cookie、重定向到 IdP 的主机，值均脱敏）。
5. **识别错误**：
   - 未提供会话凭据且网关 302 到非环境域 → `AUTH_SSO_REDIRECT`（exit 3），details 含 `stage`（`getAppToken`/`metadata`/`sql`/`monitor`）、`idp_host`、`redirect_url` 与修复 hint；工具禁用自动重定向，不会跟随到 IdP，也不会把苍穹会话 Cookie 发往 IdP；
   - 凭据库 Cookie 过期或 `session_required` 环境缺少有效会话 → `AUTH_SESSION_EXPIRED`（exit 3），按 hint 重新登录浏览器并重新导入；`auth status` 可查看本地有效期与剩余秒数；
   - 外部 `app_token`/`access_token` 过期 → `AUTH_TOKEN_EXPIRED`（exit 3），重新签发即可（不会降级为 SSO 错误）；
   - 401/403 或 SSO 重定向时工具最多重试 1 次，避免认证循环；跨域 SSO 重定向不跟随、直接上报。
6. **企业代理与自定义 CA**：`--proxy <url>` / `COSMIC_PROXY` / `config.json` 的 `proxy` 走企业代理并遵循 `NO_PROXY`；`--cacert <pem>` / `COSMIC_CACERT` / `config.json` 的 `cacert` 追加自定义根证书（如企业网关 CA），TLS 校验保持开启；`env show` 展示脱敏后的代理与 CA 配置。
7. **Monitor 同源 SSO**：`monitor` 收到 SSO 302 返回 `MONITOR_SSO_REDIRECT`（exit 3）；配合 `--monitor-cookie` / `COSMIC_MONITOR_COOKIE` 与 `--monitor-csrf-token` / `COSMIC_MONITOR_CSRF_TOKEN` 复用浏览器会话，缓存与 `--force-relogin` 兼容。

> 凭据安全：明文 Cookie 不会写入 `config/*.json`、`logs/cosmic.log`、`--output` JSON 或异常堆栈；凭据库与 Monitor 会话缓存均为加密信封（Windows DPAPI）；`--verbose` 日志只记录脱敏摘要；`--no-persist` 可让本次进程不写凭据库；`auth clear --env <id>` 清除凭据库条目。

---

## 7. 错误码速查

- 完整清单见第 4.2 节退出码表及各命令小节；
- 常见场景定位：

| 现象 | 可能原因与处理 |
| --- | --- |
| `ENV_NOT_FOUND` / `ENV_NOT_SELECTED` | 检查 `--env`、`COSMIC_ENV`、`defaultEnv`；`env list` 看可用环境；`ENV_NOT_SELECTED` 时 details 列出候选 |
| `ENV_EMPTY` | `environments.json` 为空数组，先 `env add` 或编辑文件 |
| `WORKSPACE_NOT_BOUND` / `WORKSPACE_AMBIGUOUS` / `WORKSPACE_NOT_FOUND` | 路径是否已 `workspace add`；多个环境绑定同一路径时需用 `--env` 明确指定；路径需为存在的目录 |
| `CONFIG_NOT_FOUND` | `--config`/`COSMIC_CONFIG` 指向的文件不存在；或需要全局配置的命令在 `config.json` 缺失时运行——先 `env init` 或在 `config.json` 补全局凭据 |
| `CONFIG_INVALID_JSON` / `CONFIG_INVALID_*` | 检查 JSON 合法性、字段范围（见 3.1/3.2）与字符集校验 |
| `AUTH_APP_TOKEN_FAILED` / `AUTH_LOGIN_FAILED` | 核对 `user/appId/appSecret`、`domain`（path 必须含 `/ierp`）、账号是否有应用授权；用 `env test` 复现 |
| `AUTH_SSO_REDIRECT` / `MONITOR_SSO_REDIRECT` | 网关 302 到 IdP：看 `error.details` 的 `stage`/`idp_host`/`redirect_url`；按 6.7 通过 `auth import-cookie` 或 `--cookie`/`--cookie-file`/`COSMIC_SESSION_COOKIE` 提供苍穹会话 Cookie（Monitor 同步提供 `--monitor-cookie`/`--monitor-csrf-token`）；或配置外部 `--app-token`/`COSMIC_APP_TOKEN`；无需本地代理 |
| `AUTH_SESSION_EXPIRED` / `AUTH_COOKIE_EXPIRED` / `AUTH_INVALID_COOKIE` | 会话失效或 Cookie 已过期/格式非法；`auth status` 查看有效期并重新登录浏览器后 `auth import-cookie`；`session_required` 环境缺少会话也会报 `AUTH_SESSION_EXPIRED` |
| `AUTH_TOKEN_EXPIRED` | 外部 `app_token`/`access_token` 过期；重新签发后通过 `--app-token`/`COSMIC_APP_TOKEN` 提供，或改用会话 Cookie+应用凭据模式；不会降级为 SSO 错误 |
| `AUTH_UNAUTHORIZED` / `AUTH_FORBIDDEN` | 登录态失效或权限不足；重试登录一次仍失败时检查账号权限/租户 |
| `CONFIG_INVALID_PROXY` / `CONFIG_INVALID_CACERT` | 代理需为 `http(s)://` URL 且含主机；`--cacert` 需为可读 PEM 证书文件；也可用 `COSMIC_PROXY`/`COSMIC_CACERT` 或 `config.json` 的 `proxy`/`cacert` |
| `SQL_API_URL_MISSING` | 环境未配置 `sql_api_url`；编辑 `environments.json` 或 `env add --sql-api-url` |
| `SQL_INPUT_CONFLICT` / `SQL_INPUT_REQUIRED` | `--sql` 与 `--file` 二选一，且必须提供一个 |
| `SQL_REJECTED` | 看 `details.reason/keyword/position`；改为只读、明确列清单；末尾只保留一个分号，去掉 `?` 占位符 |
| `SQL_ROWS_TRUNCATED`（警告） | 返回已按 `--max-rows` 截断；用 `totalRowCount` 判断是否还有更多数据 |
| `LIB_DB_NOT_INITIALIZED` / `LIB_DB_EXISTS` / `LIB_DB_SCHEMA_MISMATCH` | 分别执行 `lib init` / 加 `--force` 重建 / 重新 `lib init --force`（schema 版本不匹配） |
| `LIB_CLASS_NOT_FOUND` / `LIB_CLASS_AMBIGUOUS` | 先 `lib sync`；用 `--package`、`--jar-name` 消歧；`lib find` 看 `matches` |
| `LIB_SOURCE_NOT_FOUND` / `SOURCE_NOT_FOUND` / `JAR_NOT_FOUND` | 换 `sources.jar`、配置 `javaPath`/`cfrJar` 或去掉 `--jar-id/--jar-name` 后重试 |
| `DECOMPILE_TIMEOUT` / `DECOMPILE_FAILED` / `DECOMPILER_UNAVAILABLE` | 检查 Java 是否可用与版本、外部 `cfrJar` 路径；反编译超时固定 120 秒无法调整，可改用已存在的 `sources.jar` 或项目源码 |
| `MONITOR_CAPTCHA_REQUIRED` | 打开 details.captchaImage 识别验证码，带 `--captcha` + `--login-id` 再登录 |
| `MONITOR_SESSION_EXPIRED` | 加 `--force-relogin` 重新登录；仍失败检查 `monitor_user/monitor_password` 与账号是否可访问 Monitor |
| `HTTP_TIMEOUT` / `HTTP_NETWORK_ERROR` / `HTTP_SERVER_ERROR` / `HTTP_RATE_LIMITED` | 检查网络与站点可达性；`sql` 子命令可用 `--retry` 对瞬时错误重试；`details.retryable` 标明是否可重试 |
| `METADATA_NOT_FOUND` | 表单 XML 无 `EntityId` 或实体标识解析失败；用 `--format xml` 查看原始响应或确认 `form` 标识 |
| `OUTPUT_WRITE_FAILED` | `--output` 路径无权限或磁盘问题；错误信封仍会打印到 stdout |
| `PARTIAL_SUCCESS`（退出码 8） | `lib init/sync` 有跳过 jar；看 stderr 的 `warning` 事件 `details.skippedJars`（或日志）定位损坏 jar，必要时清理后重跑 |
| 中文/乱码/截断 | 终端编码应为 UTF-8；日志与部分 details 字段可能按字节截断（如 SQL 日志 2048 字节） |

---

## 8. 安全说明

- **凭据保护**：`appSecret`、`appToken`/`accessToken`、Monitor 口令与会话 cookie 只在内存与必要的本地缓存中使用；stdout 信封与日志中对敏感字段（`appSecret`、`password`、`monitor_password`、`Authorization`、`Cookie`、各类 token 等）统一脱敏为 `***`；`env list` 不返回密钥，`env show` 默认隐藏、仅显式 `--show-secrets` 时显示。
- **会话凭据加密存储**：凭据库位于 `<tool_dir>/db/auth-credentials.dat`（Windows DPAPI 加密信封，非 Windows 本机密钥派生流加密 + 0600），保存的是加密后的 Cookie/app_token/access_token；`config/*.json` 仅保存可选引用键 `session_cookie_ref`，不保存明文值。`auth status`/`env doctor`/`env test --verbose` 仅输出脱敏摘要。
- **凭据传递**：优先 `--app-secret-stdin` / `--monitor-password-stdin` 或环境变量；避免把密钥直接写在命令行参数里（会进入 shell 历史/进程列表）。`-stdin` 参数会从标准输入读取到 EOF 后去除首尾空白，适合管道/重定向（如 `Get-Content secret.txt | cosmic-dev-tool env add ... --app-secret-stdin`）。
- **本地会话与缓存**：
  - Monitor 会话缓存位于 `<tool_dir>/db/monitor-session-{env}-{user哈希}.json`，TTL 1800 秒，绑定环境、baseURL、用户名，多环境/多用户彼此隔离；缓存以 DPAPI/本机密钥加密信封存储（旧版明文缓存读取时自动迁移为密文），可用 `monitor logout` 清除。
  - Lib 索引与源码缓存位于 `<tool_dir>/db/{env_id}-lib.db`；`lib init --force` 会清空重来。
  - 所有本地文件存放于 `tool_dir` 下，不在项目目录产生临时文件；CFR 反编译临时文件在系统临时目录中由工具自行清理（失败时保留供排查，路径见错误 details/日志）。
- **网络**：仅访问环境 `domain`（及派生出的 SQL API、Monitor、元数据地址）与显式配置的代理；统一 HTTP 客户端禁用自动重定向，遇到指向非环境域的重定向不上报为登录失败而是返回 `AUTH_SSO_REDIRECT`，不会跟随到 IdP，也不会把苍穹会话 Cookie 发往 IdP。默认保持 TLS 证书校验；内网企业 CA 可通过 `--cacert`/`COSMIC_CACERT`/`config.json` 的 `cacert` 追加 PEM 根证书；`--proxy`/`COSMIC_PROXY`/`proxy` 支持企业代理并遵循 `NO_PROXY`。`http` 非回环站点会有 `INSECURE_HTTP` 警告，生产环境请使用 `https`。**无需本地 MITM 代理或临时根证书**。
- **SQL 只读**：本地守卫生效于 `sql query`、`sql columns` 生成的 SQL；仍需在数据库侧使用只读数据源账号，防止通过函数/注释绕过造成写入或延时。
- **超时与重试**：默认 HTTP 超时 60 秒（可配置 1..600），可通过 `COSMIC_HTTP_TIMEOUT` 或 `httpTimeoutSeconds` 调整；`--retry` 仅适用于 `sql query/columns/preset`，只对标记为可重试的瞬时错误生效，且重试次数上限为 5；反编译超时 120 秒。
- **原始日志**：`monitor query --raw N` 会带回原始日志记录（可能包含请求参数、SQL 文本、业务数据），请按所在组织的数据安全要求处理输出文件。

## 9. 扩展阅读

| 文档 | 内容 |
| --- | --- |
| [开发设计文档](design/开发设计文档.md) | 总体架构、模块划分、关键流程与设计决策 |
| [命令设计](design/cosmic-dev-tool%20命令设计.md) | 各命令的参数、输出与错误码详细设计 |
| [元数据统一 JSON 结构设计](design/元数据统一JSON结构设计.md) | 统一 JSON 文档的完整 schema 与字段语义 |
| [统一元数据样例](design/samples/unified-metadata-sample.json) | 一份完整的统一 JSON 示例 |

---

*如文档描述与程序实际行为冲突，以 `--help` 及实际输出为准。*
