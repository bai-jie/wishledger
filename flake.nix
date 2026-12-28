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
          # 程序里内嵌了 tsrs
          postInstall = ''
            install -Dm644 -t $out/share/licenses/wishledger/tsrs \
              crates/core/licenses/tsrs/{LICENSE,NOTICE}
          '';
          meta.mainProgram = "wishledger";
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
      # 编译桌面版用：nix develop .#desktop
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
