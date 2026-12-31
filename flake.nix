{
  description = "用自然语言许愿生成应用，并看清它们能做什么、做过什么、哪些能撤销";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      each =
        f:
        lib.genAttrs [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ] (
          system: f nixpkgs.legacyPackages.${system}
        );
    in
    {
      packages = each (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "wishledger";
          version = (lib.importTOML ./Cargo.toml).workspace.package.version;
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./LICENSE
              ./apps
              ./crates
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [
            "-p"
            "wishledger"
          ];
          # nixpkgs 默认用系统的 AWS-LC 和 SQLite；我们用 Cargo.lock 锁定的那份源码，和其他平台一致
          preBuild = "unset AWS_LC_SYS_USE_SYSTEM LIBSQLITE3_SYS_USE_PKG_CONFIG";
          # 测试要建 namespace，nix 的构建沙箱里跑不了；由 CI 直接跑 cargo test
          doCheck = false;
          # 程序里内嵌了 tsrs 和 Adobe 的编码表。全部第三方许可证的清单这里没有做，见 docs/status.md
          postInstall = ''
            install -Dm644 -t $out/share/licenses/wishledger LICENSE
            install -Dm644 -t $out/share/licenses/wishledger/tsrs \
              crates/core/licenses/tsrs/{LICENSE,NOTICE}
            install -Dm644 -t $out/share/licenses/wishledger/adobe-cmap crates/core/licenses/adobe-cmap/LICENSE
          '';
          meta = {
            mainProgram = "wishledger";
            license = lib.licenses.mit;
          };
        };
      }
      # 桌面版，带着命令行程序。锁文件和主工作区的不是同一个
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
        desktop = pkgs.rustPlatform.buildRustPackage {
          pname = "wishledger-desktop";
          version = (lib.importTOML ./crates/desktop/Cargo.toml).package.version;
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./crates/desktop
              # 编译时直接用这几个文件
              ./crates/core/src/autostart.rs
              ./crates/core/src/core_dump.rs
              ./crates/core/src/version.rs
              ./crates/cli/src/places.rs
              ./crates/core/src/web/assets/icon.svg
            ];
          };
          cargoRoot = "crates/desktop";
          buildAndTestSubdir = "crates/desktop";
          cargoLock.lockFile = ./crates/desktop/Cargo.lock;
          nativeBuildInputs = with pkgs; [
            pkg-config
            wrapGAppsHook3
          ];
          buildInputs = [ pkgs.webkitgtk_4_1 ];
          # 由 desktop.yml 跑，有的要会话的 D-Bus
          doCheck = false;
          # 它启动同一个目录里的 wishledger
          postInstall = ''
            ln -s ${lib.getExe self.packages.${pkgs.stdenv.hostPlatform.system}.default} $out/bin/wishledger
            install -Dm644 -t $out/share/applications crates/desktop/wishledger-desktop.desktop
            install -Dm644 -t $out/share/mime/packages crates/desktop/wishledger-app.xml
            install -Dm644 crates/desktop/icons/icon.png \
              $out/share/icons/hicolor/256x256/apps/wishledger-desktop.png
          '';
          # wishledger 是链接，不要包
          dontWrapGApps = true;
          postFixup = "wrapGApp $out/bin/wishledger-desktop";
          meta = {
            mainProgram = "wishledger-desktop";
            license = lib.licenses.mit;
          };
        };
      });

      # 在真正的 NixOS 虚拟机里试一遍，要 KVM
      checks = lib.genAttrs [ "x86_64-linux" ] (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          nixos = pkgs.testers.runNixOSTest {
            name = "wishledger";
            nodes.machine = {
              environment.systemPackages = [ self.packages.${system}.default ];
              users.users.alice.isNormalUser = true;
            };
            testScript = ''
              machine.wait_for_unit("multi-user.target")
              print(machine.succeed("su - alice -c 'sh ${./tests/nix/smoke.sh} wishledger ${./apps}' 2>&1"))
            '';
          };
        }
      );

      devShells = each (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.default ];
          packages = with pkgs; [
            clippy
            rustfmt
            rust-analyzer
            python3
            git
          ];
        };
      }
      # 编译桌面版用，怎么进入见 README 的“试用”
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
        desktop = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            pkg-config
            webkitgtk_4_1
          ];
        };
      });
    };
}
