# 用 WebKit 和 Firefox 跑界面测试的镜像：在 run.py 用的镜像上加 Playwright 和它自己编译的两个浏览器（多约 1.1 GB）。在仓库根目录：
#   docker build -t wishledger-ui-browsers --build-arg BASE=filestore-ui-check:latest - < tests/ui/browsers.Containerfile
ARG BASE
FROM $BASE
ENV PLAYWRIGHT_BROWSERS_PATH=/tools/browsers
RUN cd /tools && npm i playwright-core@1.66.1 --ignore-scripts --min-release-age=7 --no-audit --no-fund \
 && npx playwright-core install --with-deps webkit firefox && rm -rf /var/lib/apt/lists/* /root/.npm && chmod -R a+rX /tools
