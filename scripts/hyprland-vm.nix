# Match Hyprland's nix/tests VM: VirtIO supplies a DRM render node that
# the hosted runner's VKMS display alone cannot provide.
let
  upstream = builtins.getFlake "github:hyprwm/Hyprland/11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947";
  pkgs = upstream.inputs.nixpkgs.legacyPackages.x86_64-linux;
  hypr = upstream.packages.x86_64-linux.hyprland;
  testBin = builtins.path { path = builtins.getEnv "RUNNER_TEMP" + "/hyprland-test"; };
  client = builtins.path { path = "/usr/bin/weston-simple-shm"; };
  tools = pkgs.runCommand "aw-limiter-test-tools" {
    nativeBuildInputs = [ pkgs.autoPatchelfHook ];
    buildInputs = [ pkgs.stdenv.cc.cc.lib pkgs.wayland ];
  } ''
    install -Dm755 ${testBin} "$out/bin/hyprland-test"
    install -Dm755 ${client} "$out/bin/weston-simple-shm"
    # runCommand does not run the standard fixup phase.
    autoPatchelf "$out/bin"
  '';
  run = pkgs.writeShellScriptBin "test-limiter" ''
    export HYPRLAND_BINARY=${hypr}/bin/Hyprland
    export AW_LIMITER_WAYLAND_TEST_CLIENT=${tools}/bin/weston-simple-shm
    export AW_LIMITER_TEST_BINARY=${tools}/bin/hyprland-test
    exec sh ${./test-hyprland-runtime.sh}
  '';
in
pkgs.testers.runNixOSTest {
  name = "aw-limiter-hyprland";
  nodes.machine = {
    programs.hyprland = { enable = true; package = hypr; };
    xdg.portal.enable = pkgs.lib.mkForce false;
    environment.systemPackages = [ run pkgs.dbus ];
    users.users.alice.isNormalUser = true;
    services.getty.autologinUser = "alice";
    virtualisation = {
      cores = 4;
      memorySize = 6144;
      qemu.options = [ "-vga none -device virtio-gpu-pci" ];
    };
  };
  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds("test -d /run/user/$(id -u alice)")
    print(machine.succeed("su - alice -c test-limiter", timeout=120))
  '';
}
