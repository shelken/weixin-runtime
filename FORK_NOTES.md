# Fork Notes (`shelken/weixin-runtime`)

本仓库 fork 自 [`ninehills/weixin-runtime`](https://github.com/ninehills/weixin-runtime)，仅做面向 Kubernetes + Authelia 反代部署与自动依赖更新的最小侵入改造，便于长期同步上游更新。

## 定制改动清单

| 文件 | 目的 | 关键开关 / 配置 |
| --- | --- | --- |
| `gateway/src/config.rs`<br>`gateway/src/main.rs` | 支持在外部认证网关（如 Authelia extAuth）后关闭 Web 端 HTTP Basic Auth，同时保留 `/mcp` 的 Bearer Token 校验与 `/skill` 的免鉴权返回；启动日志打印 Basic Auth 状态 | `GATEWAY_DISABLE_BASIC_AUTH=true`（默认 `false`，兼容上游） |
| `Dockerfile`<br>`root/etc/selkies-entrypoint.sh` | 钉死基础镜像版本与 SHA256 digest；更新 OCI source/documentation label 指向本 fork；显式暴露 Selkies 分辨率/帧率/码率环境变量并支持 `SELKIES_EXTRA_ARGS` 透传；给 `COPY root/ /` 与 `autostart` 补 `--chown=1000:1000` 并将 `chown` 范围扩大至 `/etc/service`（恢复上游 `selkies/base` rootless 目录属主） | `DISPLAY_SIZEW`（默认 `1920`）、`DISPLAY_SIZEH`（默认 `1080`）、`SELKIES_FRAMERATE`（默认空，沿用 Selkies 内置 `60`）、`SELKIES_VIDEO_BITRATE`（默认空，沿用 Selkies 内置 `8000` kbps）、`SELKIES_EXTRA_ARGS` |
| `root/wechat-container-start` | 放宽非 root 启动校验：当以非 root（`EUID != 0`）运行时不再因 `image_uid != uid` 直接退出，改为验证实际目录读写权限后放行；明确禁止对 `/config` 与 `/config/xwechat_files` 做任何递归 `chown`/`chmod`；保持 root + `PUID`/`PGID` 上游 Compose 路径兼容 | Kubernetes `securityContext.runAsNonRoot: true` |
| `.github/workflows/docker.yml`<br>`.renovaterc.json5` | 将所有 GitHub Actions 固定到 commit SHA 并引入 Renovate 管理 `dockerfile`、`github-actions`、`cargo` 依赖升级 | `.renovaterc.json5` |
| `csrc/ptracer_any.c`<br>`Dockerfile` | 拦截 `prctl()`，阻止 `libcrashpad_client.so` 将 `PR_SET_PTRACER` 覆盖为 `crashpad_handler` PID 或清零 `PR_SET_DUMPABLE`（编译补 `-ldl`），确保无 `CAP_SYS_PTRACE` 下 `wx init` 可读 `/proc/<pid>/mem` | 默认启用（`LD_PRELOAD`） |

### 低带宽 / 远程节点推荐参数（如 `vps-oc-arm`）

- `DISPLAY_SIZEW="1280"`、`DISPLAY_SIZEH="720"`
- `SELKIES_FRAMERATE="24"`（或 `"24,8-30"` 限制客户端上限）
- `SELKIES_VIDEO_BITRATE="2000"`（kbps，或 `"2000,500-4000"`）

## 同步上游步骤

1. 拉取上游最新提交：
   ```bash
   git fetch upstream
   ```
2. 在新建的同步分支上合并上游主分支：
   ```bash
   git checkout -b sync/upstream-$(date +%Y%m%d) main
   git merge --no-ff upstream/main
   ```
3. 重点复核可能出现冲突的定制点：
   - `gateway/src/config.rs` 与 `gateway/src/main.rs` 中的 `GATEWAY_DISABLE_BASIC_AUTH` 逻辑与测试
   - `Dockerfile` 中的镜像 digest、OCI label 与 ENV 声明
   - `root/etc/selkies-entrypoint.sh` 中的 `SELKIES_EXTRA_ARGS` 透传
   - `root/wechat-container-start` 中的非 root 权限校验路径（确认未引入对 `/config` 的递归 `chown`/`chmod`）
   - `.github/workflows/docker.yml` 中的 Action commit SHA 固定
4. 合并后运行 `cargo test --manifest-path gateway/Cargo.toml` 与 `cargo test --manifest-path wx-cli/Cargo.toml` 确认测试通过，再提 PR 合入 `main`。

## 已知局限（暂保留上游现状）

- **`s6-svscan` 与可写根文件系统**：上游 `selkies/base` 使用 `s6-svscan` 监管桌面与网关多进程，运行期需写入 `/etc/service/*/down` 与 `supervise`，因此 K8s 部署需设 `readOnlyRootFilesystem: false`。为便于对齐上游，暂不拆分多进程容器。
- **非 `1000` UID 运行限制**：上游基础镜像 `/etc/service` 属主为 `ubuntu`（UID `1000`）；若以其他非 root UID 启动，需额外确保 `/etc/service` 可写。
- **`SELKIES_EXTRA_ARGS` 拆分边界**：`root/etc/selkies-entrypoint.sh` 未使用 `eval`，但按 shell 默认分词展开；参数值含空格、引号或通配符时可能被拆分。
- **其他功能限制**：暂不拆分 `READ_TOKEN`/`ADMIN_TOKEN`、健康检查未细分微信登录态、保留 QQ/`pcmanfm`/自签 TLS、无新消息主动推送、V2 `.dat` 图片解密与冷分片依赖上游。

## 维护约定

- 不要修改上游未涉及的目录（如 `wx-cli/`、`skills/`、`csrc/`），最大化降低合并冲突。
- 后续扩展项（拆分 token、健康检查细分、组件精简、Webhook、V2 图片解密等）统一追踪在 [Issue #1](https://github.com/shelken/weixin-runtime/issues/1)。
