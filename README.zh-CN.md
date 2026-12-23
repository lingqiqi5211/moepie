<div align="center">
<img src="assets/brand/icon-256.png" width="112" alt="moepie">

# moepie

**所有 Agent 的模型，一个本地网关。**

[English](README.md)
</div>

> 这个分支是 0.2.0 重写版，目前可以从源码运行[本机网关](docs/guide/cli.md)，支持 Chat 和 Responses 双向转换。
> 日常使用请从 [Releases](https://github.com/lingqiqi5211/moepie/releases/latest) 下载 0.1.x，
> 源码和手册在 [`main`](https://github.com/lingqiqi5211/moepie/tree/main) 分支。

moepie 通过本机的一个网关，把各种编程 Agent 接到任意模型上，额度用完时自动换到下一个账号。
0.2.0 用 Rust 网关、Tauri 桌面壳和一套 React 界面重写，桌面、浏览器和手机共用同一个界面。
除了[更新日志](CHANGELOG.md)里列明移除的功能，0.1.x 能做的都做到之后才会正式发布。

- [参与开发](CONTRIBUTING.md)
- [架构](docs/architecture.md)
- [保持兼容的内容](docs/contracts/public-compat.md)

## 许可证

[MIT](LICENSE)。moepie 是 [yetone/magpie](https://github.com/yetone/magpie) 的 fork。
