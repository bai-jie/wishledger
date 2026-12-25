# 内嵌的 TypeScript 编译器

用来在沙箱的子进程里做类型检查（`src/checker/`），不需要 Node。内容没有改动，只挑了需要的文件压缩在一起。

- 来源：<https://registry.npmjs.org/typescript/-/typescript-6.0.3.tgz>（微软，Apache-2.0）
- 原包的校验和（npm 的 `integrity`）：`sha512-y2TvuxSZPDyQakkFRPZHKFm+KKVqIisdg9/CZwm9ftvKXLP8NRWj38/ODjNbr43SsoXqNuAisEf1GdCxqWcdBw==`
- `bundle.json.zz` 的 SHA-256：`0e6197c99a47a0673804bd185db96034a875d8189ce69715c80f528d86a56276`（测试会核对）
- 许可证：`LICENSE.txt`、`ThirdPartyNoticeText.txt`，也编进了程序（`wishledger licenses`）

6.x 是最后一个用 JavaScript 写的大版本；7.x 是独立的原生程序（7.1 起有 API，但和这里用的不同），不能直接升级。

重新打包：下载原包，核对校验和，`python3 -I pack.py typescript-6.0.3.tgz`，再更新上面的 SHA-256。
