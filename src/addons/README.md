# RustPBX Addon 架构

RustPBX 由一个小型核心加可选的 addon 组成。addon 是一个实现了 `Addon` trait 的 Rust crate，
通过 Cargo feature 编入，并在启动时由应用程序二进制装配。

社区 addon 位于本仓库。商业 addon 以独立仓库发布，不在本代码树中。

## 1. 组件

1. **Addon trait** —— 生命周期钩子、API/UI 路由与侧边栏注入
   （`src/addons/mod.rs`）。
2. **Addon 注册表** —— 收集已启用的 addon 并合并它们的 router
   （`src/addons/registry.rs`）。
3. **Feature 开关** —— 控制哪些 addon 被编译（`Cargo.toml`）。
4. **应用程序二进制** —— 通过 `AppBuilder` 装配 addon。

## 2. 目录结构

```
src/addons/
  mod.rs          # Addon trait 与共享类型
  registry.rs     # Addon 注册表
  events.rs       # 面向 addon 的事件通道
  acme/           # ACME 证书管理
  archive/        # 通话归档
  transcript/     # 转写
  observability/  # Prometheus 指标
  queue/          # 队列引擎
```

## 3. Addon trait

```rust
#[async_trait]
pub trait Addon: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str { "" }
    fn category(&self) -> AddonCategory { AddonCategory::Community }

    async fn initialize(&self, state: AppState) -> anyhow::Result<()>;
    fn router(&self, state: AppState) -> Option<Router>;
    fn sidebar_items(&self) -> Vec<SidebarItem> { vec![] }
    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> { vec![] }
}
```

## 4. Feature 开关

```toml
[features]
addon-acme = ["console", "instant-acme"]
addon-archive = ["console", "dep:async-compression", "dep:csv-async"]
addon-transcript = ["console"]
addon-observability = ["metrics-exporter-prometheus"]

default = [
    "console",
    "addon-acme",
    "addon-transcript",
    "addon-archive",
    "addon-observability",
]
```

## 5. 装配应用程序

社区版二进制是 `AppBuilder` 的一层薄封装。添加了自定义 addon 的发行版将 addon 传给
`main_with_addons`：

```rust
fn main() -> anyhow::Result<()> {
    rustpbx::builder::main_with_addons(vec![
        std::sync::Arc::new(MyAddon::new()),
    ])
}
```

`src/bin/rustpbx.rs` 是参考装配方式。`examples/external-demo-addon` 展示了一个不触碰核心源码
即可实现的完整 addon。

## 6. 在核心构建中注册 addon

```rust
#[cfg(feature = "addon-acme")]
pub mod acme;

#[cfg(feature = "addon-archive")]
pub mod archive;
```

每个 addon 都登记在 `Cargo.toml` 对应的 feature 中，并由需要它的二进制注册。各 addon 的数据库
迁移记录在一张专用表中，从而可以增删某个 addon 而不影响其他 addon。

## 7. 商业 addon

商业 addon 遵循相同的 `Addon` trait，但位于各自独立的仓库（例如 `rustpbx-commerce`、
`rustpbx-cc`、`rustpbx-wholesale`），由相应发行版作为依赖引入。
社区仓库不包含任何商业 addon 源码。
