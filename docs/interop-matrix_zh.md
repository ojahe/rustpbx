# 外部 SIP 对端互通矩阵（Interop Matrix）

> 更新：2026-12-28。状态口径：只有由真实 SIP 对端实跑产出 `observations.json` 且
> `rustpbx-testkit gate` 通过（无 `--allow-unverified`）的条目才算通过；未执行的对端保持
> `待环境/待执行`，不伪造 passed。

## 1. 观测清单契约

`crates/rustpbx-testkit` 的 `InteropManifest` 格式：

```json
{
  "cases": {
    "sipp-digest-register": {
      "register_success": true,
      "invite_bye": true,
      "rtp_sent": 0,
      "rtp_received": 0
    },
    "sipp-rtp-g711u": {
      "register_success": true,
      "invite_bye": true,
      "rtp_sent": 250,
      "rtp_received": 250
    }
  }
}
```

字段含义与 stable/beta 期望见 `crates/rustpbx-testkit/src/lib.rs` 的 `Observed` / `CaseExpect`。
门禁命令：

```bash
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- \
  gate --manifest <observations.json> --json
```

门禁同时执行 8 条 RFC 4475/3261 协议向量；未提供的 beta/preview case 默认跳过，只有 stable
case 必须通过（除非显式 `--allow-unverified`，本仓库验收不使用）。

## 2. SIPp 3.8.0（stable 两 case 实跑通过）

- 环境：2026-12-28，Windows 10 宿主 + Docker Desktop（Linux 容器
  `rustpbx-u24-test:local`），`rustpbx` Linux release 二进制（`--features commerce`），
  SIPp 静态二进制 `sipp 3.8.0`（`docker.1ms.run/sipp/sipp:3.8.0`）。
- 脚本：`scripts/run_interop_matrix.py`（容器内入口 `scripts/run_interop_matrix.sh`）。
  单进程启动真实 `rustpbx`（memory 后端用户 `bob`/`alice`，`media_proxy = "all"`，PCMU），
  alice 端为 SIPp mixed UAS（`uas_register.xml` + `alice_uas.xml`，`-au alice -ap 123456`，
  回放 `g711u_5s.pcap`），bob 端为 SIPp UAC（`uac_invite.xml -s alice -au bob -ap 123456
  -m 1 -rtp_echo`）。两端使用不同 127/8 回环地址（`127.0.0.2` / `127.0.0.3`）避免同 IP
  RTP 回声环路。
- 观测判定：
  - `register_success`：alice SIPp 消息日志收到 `SIP/2.0 200 OK` 且 `CSeq: 2 REGISTER`
    （Digest 401 挑战 → 认证重发）；
  - `invite_bye`：bob 消息日志收到 INVITE 的 200 OK（`CSeq: 2 INVITE`）且发出 `BYE`，
    同时 SIPp 统计 `SuccessfulCall(C)==1`、`FailedCall(C)==0`；
  - `rtp_sent` / `rtp_received`：SIPp `-trace_screen` 的 `Total RTP pckts sent`（alice）与
    `Total echo RTP pckts 1st stream`（bob）计数器，要求双方各 ≥250。
- 实测结果（`interop-work/run2/`）：

| 指标 | 值 |
|---|---|
| `register_success` | `true` |
| `invite_bye` | `true` |
| `rtp_sent` | 250 |
| `rtp_received` | 250 |
| 汇总报告 `report.json` | `passed=true`，无失败断言 |
| `testkit gate --manifest observations.json --json` | `release_ready: true`，EXIT=0，8/8 协议向量通过 |

复现：

```bash
# 容器内（或 Linux 主机，本机 SIPp 可执行文件通过 -v 挂到 /usr/local/bin/sipp）
python3 scripts/run_interop_matrix.py \
  --bin /pkg/rustpbx --sipp /usr/local/bin/sipp \
  --testkit /pkg/testkit \
  --workdir /work/run --manifest /work/run/observations.json
```

## 3. 其他对端状态

| 对端 | 状态 | 说明 |
|---|---|---|
| SIPp 3.8.0（REGISTER digest / INVITE+RTP+BYE） | 已通过（stable） | 见 §2，manifest + gate 通过 |
| Asterisk | 未执行（beta） | 规划 Docker 适配器；需准备配置与镜像；不伪造观测 |
| FreeSWITCH | 未执行（beta） | 同上 |
| Kamailio | 未执行（beta） | 同上 |
| OpenSIPS | 未执行（beta） | 同上 |
| baresip | 未执行（preview） | 同上 |
| 真实运营商/Teams/IMS | 需外部环境 | 需真实凭据与对端，见 `docs/long-tail-protocols_zh.md` |

## 4. 复现脚本与产物

- `scripts/run_interop_matrix.py`、`scripts/run_interop_matrix.sh`（`.sh` 已加入 `.gitignore` 白名单）
- `tests/sipp-bench/uas_register.xml`、`alice_uas.xml`、`uac_invite.xml`、`g711u_5s.pcap`
- 实跑证据（不入库，构建机保留）：`E:\rustpbx-build\interop-work\run2\`
  （`observations.json`、`report.json`、`gate.json`、SIPp 消息/屏幕日志）
