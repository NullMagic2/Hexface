"""Module: hexface.tests.sdk_cache
Purpose: Verify installed SDK source revisions invalidate cached dependencies exactly once.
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
        self.checks=self.root/'.cargo-checksum.json';self.checks.write_text('{"files":{"module":"old"}}')
        self.data={'target_directory':str(self.root/'target')}
        self.patcher=patch.object(build,'SDK_MANIFEST',self.manifest);self.patcher.start();self.addCleanup(self.patcher.stop)

    def test_unchanged_source_reuses_the_invalidated_cache(self):
        with patch.object(build.subprocess,'run')as cargo:
            first=build.prepare_sdk_cache(self.data);second=build.prepare_sdk_cache(self.data)
        self.assertEqual(first,second);self.assertEqual(cargo.call_count,1)

    def test_same_crate_version_with_new_source_and_malformed_markers_trigger_invalidation(self):
        with patch.object(build.subprocess,'run')as cargo:
            first=build.prepare_sdk_cache(self.data);self.checks.write_text('{"files":{"module":"new"}}')
            second=build.prepare_sdk_cache(self.data);self.assertNotEqual(first,second)
            (self.root/'target/hexface-installed-sdk.json').write_text('{')
            build.prepare_sdk_cache(self.data)
        self.assertEqual(cargo.call_count,3)

    def test_failed_cleanup_does_not_publish_a_qualified_cache_marker(self):
        with patch.object(build.subprocess,'run',side_effect=RuntimeError('clean failed')):
            with self.assertRaisesRegex(RuntimeError,'clean failed'):build.prepare_sdk_cache(self.data)
        self.assertFalse((self.root/'target/hexface-installed-sdk.json').exists())


if __name__=='__main__':unittest.main()
