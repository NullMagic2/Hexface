"""Module: hexface.tests.sdk_cache
Purpose: Verify installed SDK archive revisions invalidate cached dependencies exactly once.
Created: 2026-12-10
Architecture: Disposable SDK/target files and a mocked Cargo boundary never remove real artifacts.
"""
import importlib.util,json,tempfile,unittest
from pathlib import Path
from unittest.mock import patch
spec=importlib.util.spec_from_file_location('build',Path(__file__).resolve().parents[1]/'tools/build_hexface.py')
build=importlib.util.module_from_spec(spec);spec.loader.exec_module(build)


class CacheTests(unittest.TestCase):
    def setUp(self):
        self.directory=tempfile.TemporaryDirectory(prefix='hexface-sdk-cache-');self.addCleanup(self.directory.cleanup)
        self.root=Path(self.directory.name);self.manifest=self.root/'Cargo.toml';self.manifest.write_text('version=0.5.0')
        self.compiler=self.root/'rustc.txt'
        for name in ("lib.rs", "build.rs", "rustc.txt"):
            (self.root/name).write_bytes(b"fixture")
        (self.root/"deps").mkdir()
        (self.root/"libhex_toolkit.rlib").write_bytes(b"!<arch>\nfixture")
        self.enterContext(patch.object(build, "installed_sdk", return_value="0.6.0-14"))
        self.data={'workspace_root':str(self.root),'target_directory':str(self.root/'target')}
        self.enterContext(patch.object(build, "SDK_MANIFEST", self.manifest))

    def test_unchanged_sdk_reuses_cache(self):
        with patch.object(build.subprocess,'run')as cargo:
            first=build.prepare_sdk_cache(self.data);second=build.prepare_sdk_cache(self.data)
        self.assertEqual(first,second);self.assertEqual(cargo.call_count,2)

    def test_compiler_change_and_malformed_marker_invalidate_both_profiles(self):
        with patch.object(build.subprocess,'run')as cargo:
            first=build.prepare_sdk_cache(self.data)
            self.compiler.write_text("different compiler")
            second=build.prepare_sdk_cache(self.data);self.assertNotEqual(first,second)
            (self.root/'target/hexface-installed-sdk.json').write_text('{')
            build.prepare_sdk_cache(self.data)
        self.assertEqual(cargo.call_count,6)

    def test_archive_and_dependency_updates_change_fingerprint(self):
        before = build.sdk_inputs()
        (self.root / "libhex_toolkit.rlib").write_bytes(b"!<arch>\nnew")
        after = build.sdk_inputs()
        self.assertEqual(before["manifest"], after["manifest"])
        self.assertNotEqual(before["source"], after["source"])
        (self.root / "deps/libexample.rlib").write_bytes(b"dependency")
        self.assertNotEqual(after["source"], build.sdk_inputs()["source"])

    def test_reject_invalid_archive_and_shared_toolkit(self):
        (self.root / "libhex_toolkit.rlib").write_bytes(b"invalid")
        with self.assertRaisesRegex(SystemExit, "prebuilt Rust archive"):
            build.sdk_inputs()
        with patch.object(build.subprocess, "check_output") as readelf:
            readelf.return_value = "(NEEDED) Shared library: [libc.so.6]"
            build.verify_static_hextk("app")
            readelf.return_value += "\n(NEEDED) Shared library: [libhex_toolkit.so.1]"
            with self.assertRaisesRegex(RuntimeError, "dynamically links HexTk"):
                build.verify_static_hextk("app")

    def test_registry_dependencies_cannot_replace_sdk_dependencies(self):
        packages = [
            {"name": "hex-toolkit", "id": "sdk", "manifest_path": str(self.manifest), "source": None},
            {"name": "serde_json", "id": "json", "manifest_path": "/registry/json/Cargo.toml",
             "source": "registry+https://github.com/rust-lang/crates.io-index"},
        ]
        node = {"id": "sdk", "dependencies": []}
        data = {"packages": packages, "resolve": {"nodes": [node, {"id": "json", "dependencies": []}]}}
        with patch.object(build, "VENDOR", self.root), patch.object(build.subprocess, "run") as cargo:
            cargo.return_value.stdout = json.dumps(data)
            self.assertEqual(build.metadata(), data)
            node["dependencies"] = ["json"]
            cargo.return_value.stdout = json.dumps(data)
            with self.assertRaisesRegex(SystemExit, "system toolkit dependency"):
                build.metadata()

    def test_failed_cleanup_does_not_publish_a_qualified_cache_marker(self):
        with patch.object(build.subprocess,'run',side_effect=RuntimeError('clean failed')):
            with self.assertRaisesRegex(RuntimeError,'clean failed'):build.prepare_sdk_cache(self.data)
        self.assertFalse((self.root/'target/hexface-installed-sdk.json').exists())


    def test_addon_is_required_only_on_request(self):
        with patch.object(build.subprocess, "run") as command:
            command.return_value.returncode = 1
            with self.assertRaisesRegex(SystemExit, "libhextk-wayland-dev is not installed"):
                build.wayland_inputs()
            self.assertEqual(command.call_count, 1)
            self.assertEqual(command.call_args.args[0][0], "dpkg-query")

    def test_isolated_system_wayland_resolution(self):
        packages = [{"name": "hex-toolkit", "id": "sdk", "manifest_path": str(self.manifest)}]
        nodes = [{"id": "sdk", "dependencies": []}]
        data = {"packages": packages, "resolve": {"nodes": nodes}}
        addon = self.root / "addon"
        with patch.object(build, "VENDOR", self.root), patch.object(build, "WAYLAND_SDK", addon), \
                patch.object(build.subprocess, "run") as cargo:
            cargo.return_value.stdout = json.dumps(data)
            self.assertEqual(build.metadata(), data)
            with self.assertRaisesRegex(SystemExit, "installed Wayland"):
                build.metadata(True)
            packages.append({"name": "hextk-wayland", "id": "addon", "manifest_path": str(addon / "Cargo.toml")})
            nodes.append({"id": "addon", "dependencies": ["sdk"]})
            cargo.return_value.stdout = json.dumps(data)
            self.assertEqual(build.metadata(True), data)
            with self.assertRaisesRegex(SystemExit, "base workspace"):
                build.metadata()
            nodes[-1]["dependencies"] = []
            cargo.return_value.stdout = json.dumps(data)
            with self.assertRaisesRegex(SystemExit, "installed HexTk adapter"):
                build.metadata(True)
            nodes[-1]["dependencies"] = ["sdk"]
            packages[1]["manifest_path"] = "/local/addon/Cargo.toml"
            cargo.return_value.stdout = json.dumps(data)
            with self.assertRaisesRegex(SystemExit, "installed Wayland"):
                build.metadata(True)
            packages[0]["manifest_path"] = "/local/sdk/Cargo.toml"
            cargo.return_value.stdout = json.dumps(data)
            for wayland in (False, True):
                with self.assertRaisesRegex(SystemExit, "installed libhextk-dev"):
                    build.metadata(wayland)


if __name__=='__main__':unittest.main()
