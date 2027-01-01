# 文档目录

先看这里，再挑和手上的事有关的读，不用全部读。

## 给用的人

- [../README.md](../README.md)：安装、使用、构建、测试。第一次用，或要编译、跑测试时看。
- [guide/relay-setup.md](guide/relay-setup.md)：想让设备不在同一个 Wi-Fi 下也能连时，一步步照着做。

## 设计

写想做成的样子。

- [design/overview.md](design/overview.md)：整体怎么设计。改应用、审批、账本、许愿、外观等，先从它的目录里找那一节。
- [design/capabilities.md](design/capabilities.md)：有哪些 actor、能力、事件。写应用、改能力时看；表格是从代码生成的。
- [design/capability-contracts.md](design/capability-contracts.md)：能力的约定、由谁实现、按需装、权限开关。做应用之间互相请求时看。
- [design/grants.md](design/grants.md)：给应用多大的权限、什么时候给。改权限、限定、期限时看。
- [design/interaction.md](design/interaction.md)：动作、层次、布局。改任何界面前看。
- [design/wish-flow.md](design/wish-flow.md)：许愿的新流程。改许愿时看。
- [design/devices.md](design/devices.md)：设备互联。改配对、连接、打开另一台、给密钥时看。
- [design/port-forwarding.md](design/port-forwarding.md)：端口转发。改 `ports/` 时看。
- [design/android.md](design/android.md)：安卓版。改 `android/`，或写 `cfg(target_os = "linux")` 时看。

## 现状和决定

- [glossary.md](glossary.md)：术语表。写文档、代码、界面文字前看。
- [code-map.md](code-map.md)：找代码在哪时看。
- [status.md](status.md)：还没实现的、和设计不同的、验证过什么。接着做某一块前看它那一节。
- [decisions.md](decisions.md)：代用户做的、等用户确认的决定。要改已有做法，或加新决定时看，按编号或标题找。

## 历史

- [history/background.md](history/background.md)：想法来源、用户说过什么。想知道为什么做这个时看。
- [history/decided.md](history/decided.md)：试验中、已确认的决定。查某个编号的原文时看。

## 怎么写

- 设计文档写想做成的样子；做到哪一步只写在 [status.md](status.md)。
- 文档不放截图进仓库。
- 新加一份文档，在这里加一句什么时候看它。
