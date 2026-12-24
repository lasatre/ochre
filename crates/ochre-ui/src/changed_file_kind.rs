//! T3's `changedFileKind.ts`: what kind of file a changed path is, by naming conventions alone.

use fancy_regex::Regex;
use std::sync::LazyLock;

/// The breakdown row a changed file counts under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Code,
    Tests,
    Mocks,
    Generated,
    Docs,
}

const GENERATED_FILES: [&str; 26] = [
    ".terraform.lock.hcl",
    "bun.lock",
    "bun.lockb",
    "cargo.lock",
    "composer.lock",
    "deno.lock",
    "flake.lock",
    "gemfile.lock",
    "go.sum",
    "go.work.sum",
    "gradle.lockfile",
    "mix.lock",
    "module.bazel.lock",
    "npm-shrinkwrap.json",
    "package-lock.json",
    "package.resolved",
    "packages.lock.json",
    "pdm.lock",
    "pipfile.lock",
    "pixi.lock",
    "pnpm-lock.yaml",
    "podfile.lock",
    "poetry.lock",
    "pubspec.lock",
    "uv.lock",
    "yarn.lock",
];
static GENERATED_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^zz_generated\.|\.generated\.|\.gen\.|\.(g|freezed)\.dart$|\.designer\.cs$|\.g(\.i)?\.cs$|\.pb\.(gw\.)?go$|\.(pb|grpc)\.swift$|\.pb(grpc|enum|json|server)?\.dart$|_pb2(_grpc)?\.pyi?$|_pb\.(js|ts|d\.ts)$|\.pb-c\.[ch]$|\.pb\.(cc|h)$|\.min\.(js|css)$|\.([cm]?js|jsx|d\.[cm]?ts|css)\.map$)").expect("a valid pattern")
});
const GENERATED_DIRS: [&str; 3] = ["__generated__", "_generated", "generated"];

static MOCK_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\.snap$|\.(mocks?|fixtures?|stubs?|fakes?)\.[^.]+$)")
        .expect("a valid pattern")
});
/// Case-sensitive after the prefix: `MockClock.ts` is a mock, `Mockup.ts` is not.
static MOCK_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([Mm]ocks?|[Ff]ixtures?|[Ss]tubs?|[Ff]akes?)([-_.A-Z]|$)")
        .expect("a valid pattern")
});
const MOCK_DIRS: [&str; 10] = [
    "__fixtures__",
    "__mocks__",
    "__snapshots__",
    "fakes",
    "fixture",
    "fixtures",
    "mock",
    "mocks",
    "stubs",
    "testdata",
];

static TEST_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\.(test|spec|e2e|eval|stories)\.[^.]+$|\.(test|spec)-d\.[cm]?[jt]sx?$|\.(cy|story)\.[cm]?[jt]sx?$|_(tests?|spec)\.[^.]+$|^test_.+\.py$|^tests\.(py|rs)$|\.tftest\.(hcl|json)$|^conftest\.py$|^(vitest|jest)\.setup\.[^.]+$|\.bats$)").expect("a valid pattern")
});
/// Case-sensitive: `FooTest.java` is a test class, `Latest.java` is not. `NativeFooSpec.mm` is a
/// module interface, so only `Test` counts there.
static CLASS_TEST_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"((Tests?|Spec)\.(java|kt|kts|scala|groovy|cs|php|swift|m)|Tests?\.mm)$")
        .expect("a valid pattern")
});
static CPP_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(cc|cpp|cxx|mm|h|hpp)$").expect("a valid pattern"));
static CPP_UNITTEST_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)_unittests?\.[^.]+$").expect("a valid pattern"));
/// `SVGTests.cpp` can be product code, so a C++ class name counts only inside a folder such as
/// `ut_host` or `UnitTests_Control`.
static CPP_CLASS_TEST_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Tests?\.(cc|cpp|cxx)$").expect("a valid pattern"));
static CPP_CLASS_TEST_DIR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(ut|ft|unittests|localtests)_").expect("a valid pattern"));
static STANDALONE_JS_TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(test|spec)\.([cm]?[jt]s|[jt]sx)$").expect("a valid pattern")
});
const TEST_DIRS: [&str; 9] = [
    "__tests__",
    "__test__",
    "cypress",
    "e2e",
    "evals",
    "spec",
    "specs",
    "test",
    "tests",
];

static DOCS_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:readme|changelog|contributing|authors|contributors|license|licence|copying|notice)$|\.(md|mdx|markdown|rst|adoc|txt)$").expect("a valid pattern")
});
/// `LICENSE-MIT`, `LICENSE-APACHE-2.0`. Case-sensitive: `license-check` is a script.
static LICENSE_VARIANT_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:LICEN[SC]E|Licen[sc]e|COPYING)[-_][\w-]+(?:\.\d+)*$").expect("a valid pattern")
});
/// Plain-text files that tools read as config or input, not prose.
static NOT_DOCS_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(requirements.*|(dev|test)-requirements|constraints.*|CMakeLists|robots|llms)\.txt$",
    )
    .expect("a valid pattern")
});
static REQUIREMENTS_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|/)requirements/[^/]+\.txt$").expect("a valid pattern"));

fn is(name: &LazyLock<Regex>, text: &str) -> bool {
    name.is_match(text).unwrap_or(false)
}

fn is_cpp_test(name: &str, dirs: &[String]) -> bool {
    is(&CPP_FILE, name)
        && (is(&CPP_UNITTEST_NAME, name)
            || dirs.iter().any(|d| d == "unittests")
            || (is(&CPP_CLASS_TEST_NAME, name) && dirs.iter().any(|d| is(&CPP_CLASS_TEST_DIR, d))))
}

/// Lockfiles and build output count as generated, and test support (mocks, fixtures, snapshots)
/// is kept apart from the tests themselves. Paths come from Git: `/` is the only separator.
pub(crate) fn classify(path: &str) -> Kind {
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", path));
    let dirs: Vec<String> = dirs.split('/').map(str::to_lowercase).collect();
    let in_dir = |set: &[&str]| dirs.iter().any(|d| set.contains(&d.as_str()));
    if GENERATED_FILES.contains(&name.to_lowercase().as_str())
        || is(&GENERATED_NAME, name)
        || in_dir(&GENERATED_DIRS)
    {
        return Kind::Generated;
    }
    if is(&MOCK_NAME, name) || is(&MOCK_PREFIX, name) || in_dir(&MOCK_DIRS) {
        return Kind::Mocks;
    }
    if is(&TEST_NAME, name)
        || is(&CLASS_TEST_NAME, name)
        || is(&STANDALONE_JS_TEST, name)
        || in_dir(&TEST_DIRS)
        || is_cpp_test(name, &dirs)
    {
        return Kind::Tests;
    }
    if (is(&DOCS_NAME, name) || is(&LICENSE_VARIANT_NAME, name))
        && !is(&NOT_DOCS_NAME, name)
        && !is(&REQUIREMENTS_PATH, path)
    {
        return Kind::Docs;
    }
    Kind::Code
}

/// T3's `isTestChangedFile`.
pub(crate) fn is_test(path: &str) -> bool {
    matches!(classify(path), Kind::Tests | Kind::Mocks)
}

/// Source, then tests, then generated files. Build output and snapshots go last even when the
/// breakdown counts them as code or test support.
fn review_tier(path: &str) -> u8 {
    let (dirs, _) = path.rsplit_once('/').unwrap_or(("", path));
    let built = dirs
        .split('/')
        .any(|d| matches!(d, "__snapshots__" | "dist" | "build" | "vendor"));
    match classify(path) {
        _ if built || path.ends_with(".snap") => 2,
        Kind::Generated => 2,
        Kind::Tests | Kind::Mocks => 1,
        Kind::Code | Kind::Docs => 0,
    }
}

/// Names in the order T3's `localeCompare` gives them, near enough: punctuation before digits
/// before letters, and case only between equal names, the small letter first.
fn collation(path: &str) -> (Vec<(u8, char)>, std::cmp::Reverse<String>) {
    const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let letters = path
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match PUNCTUATION.find(c) {
            Some(at) => (0, char::from(at as u8)),
            None if c.is_numeric() => (1, c),
            None => (2, c),
        })
        .collect();
    (letters, std::cmp::Reverse(path.to_owned()))
}

/// Keeps each folder's files together, in the order each entry first appears.
fn group_by_directory<T>(files: Vec<(String, T)>, depth: usize) -> Vec<(String, T)> {
    let mut groups: Vec<(String, Vec<(String, T)>)> = Vec::new();
    for file in files {
        let mut rest = file.0.split('/').skip(depth);
        let mut key = rest.next().unwrap_or_default().to_owned();
        if rest.next().is_some() {
            key.push('/');
        }
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, group)) => group.push(file),
            None => groups.push((key, vec![file])),
        }
    }
    groups
        .into_iter()
        .flat_map(|(key, group)| {
            if key.ends_with('/') {
                group_by_directory(group, depth + 1)
            } else {
                group
            }
        })
        .collect()
}

/// T3's `orderDiffFilesForReview`: source, then tests, then generated files, each by path, with
/// every folder kept together so the list matches a file tree.
pub(crate) fn order_for_review<T>(files: Vec<T>, path_of: impl Fn(&T) -> &str) -> Vec<T> {
    let mut ranked: Vec<(String, T)> = files
        .into_iter()
        .map(|f| (path_of(&f).to_owned(), f))
        .collect();
    ranked.sort_by_cached_key(|(path, _)| (review_tier(path), collation(path)));
    group_by_directory(ranked, 0)
        .into_iter()
        .map(|(_, f)| f)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_sorted_as_t3_sorts_them() {
        for (path, kind) in [
            (
                "App.xcworkspace/xcshareddata/swiftpm/Package.resolved",
                Kind::Generated,
            ),
            ("go.work.sum", Kind::Generated),
            ("MODULE.bazel.lock", Kind::Generated),
            ("pixi.lock", Kind::Generated),
            ("gen/user_pb.d.ts", Kind::Generated),
            ("proto/user_pb2_grpc.pyi", Kind::Generated),
            ("lib/models/user.freezed.dart", Kind::Generated),
            ("Sources/Proto/user.pb.swift", Kind::Generated),
            ("Sources/Proto/user.grpc.swift", Kind::Generated),
            ("lib/src/user.pbgrpc.dart", Kind::Generated),
            ("api/user.pb.gw.go", Kind::Generated),
            ("api/v1/zz_generated.deepcopy.go", Kind::Generated),
            ("Forms/MainForm.Designer.cs", Kind::Generated),
            ("Models/User.g.cs", Kind::Generated),
            ("obj/MainWindow.g.i.cs", Kind::Generated),
            ("Program.cs", Kind::Code),
            ("Sources/App/GrpcClient.swift", Kind::Code),
            ("src/types.pyi", Kind::Code),
            ("src/contest.py", Kind::Code),
            ("polls/Tests.py", Kind::Tests),
            ("polls/contests.py", Kind::Code),
            ("codex-rs/core/src/session/tests.rs", Kind::Tests),
            ("src/host/ut_host/SearchTests.cpp", Kind::Tests),
            ("Source/WebCore/svg/SVGTests.cpp", Kind::Code),
            ("lldb/source/Utility/FileSpec.cpp", Kind::Code),
            ("clang/unittests/Format/FormatTestComments.cpp", Kind::Tests),
            ("unittests/README.md", Kind::Docs),
            ("docs/python_unittest.md", Kind::Docs),
            ("test/fixtures/pr.json", Kind::Mocks),
            ("src/MockTransport.ts", Kind::Mocks),
            ("pnpm-lock.yaml", Kind::Generated),
            ("convex/_generated/api.d.ts", Kind::Generated),
            ("src/agent.eval.ts", Kind::Tests),
            ("packages/parser/test.js", Kind::Tests),
            ("src/Spec.TSX", Kind::Tests),
            ("scripts/test.json", Kind::Code),
            ("src/latest.ts", Kind::Code),
            ("__mocks__/Button.stories.tsx", Kind::Mocks),
            ("README.md", Kind::Docs),
            ("README", Kind::Docs),
            ("packages/example/CHANGELOG", Kind::Docs),
            ("LICENCE", Kind::Docs),
            ("crates/bevy_ecs/LICENSE-APACHE", Kind::Docs),
            ("bin/license-check", Kind::Code),
            ("__fixtures__/README", Kind::Mocks),
            ("src/License.ts", Kind::Code),
            ("bin/readme-tool", Kind::Code),
        ] {
            assert_eq!(classify(path), kind, "{path}");
        }
    }

    fn order(paths: &[&str]) -> Vec<String> {
        order_for_review(paths.to_vec(), |p| p)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn source_comes_before_tests_and_generated_files() {
        let source = ["src/app.ts", "src/dist.ts", "src/testing.ts"];
        let tests = [
            "src/__tests__/app.ts",
            "src/app_test.go",
            "src/app.spec.tsx",
            "src/app.test.ts",
            "src/test_app.py",
            "test/app.ts",
            "tests/helpers/app.ts",
        ];
        let generated = [
            "apps/web/package-lock.json",
            "dist/app.js",
            "packages/core/vendor/lib.js",
            "pnpm-lock.yaml",
            "public/app.min.js",
            "src/__snapshots__/app.ts",
            "src/api.generated.ts",
            "src/app.test.ts.snap",
        ];
        let mut all: Vec<&str> = [&generated[..], &tests, &source].concat();
        all.reverse();
        // Generated files under src/ stay in src/ so the list matches the tree.
        let expected = [
            &source[..],
            &tests[..5],
            &generated[5..],
            &tests[5..],
            &generated[..5],
        ]
        .concat();
        assert_eq!(order(&all), expected);
    }

    #[test]
    fn a_test_listed_last_joins_its_folder() {
        assert_eq!(
            order(&[
                "server/device/Host.ts",
                "web/settings.ts",
                "server/ws.ts",
                "server/device/Host.test.ts",
                "web/settings.test.ts",
            ]),
            [
                "server/device/Host.ts",
                "server/device/Host.test.ts",
                "server/ws.ts",
                "web/settings.ts",
                "web/settings.test.ts",
            ]
        );
    }
}
