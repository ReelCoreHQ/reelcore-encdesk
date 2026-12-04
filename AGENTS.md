# 仓库规则

- 只做 Windows（x86_64）。构建在 GitHub Actions 的 windows-latest 上跑（`.github/workflows/build.yml`），本地 Linux 只改代码不出包。
- encode 的版本由 `encode.lock` 钉住（提交号）；外壳和 encode 的接口（配置项、环境变量、`/login`、`[worker] backend`）改动两边同一个分支名一起改。
- 第三方程序都在 `scripts/` 里按固定版本 + SHA256 下载或从源码编译；不把二进制提交进仓库。
- 密钥只经凭据管理器 → 环境变量交给后台，不写日志、不写文件（设置页密码框可点眼睛按钮查看/编辑）。
