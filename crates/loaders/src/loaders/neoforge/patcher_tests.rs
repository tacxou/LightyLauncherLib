use super::*;
use std::io::Write;
use tempfile::TempDir;
use zip::{write::SimpleFileOptions, ZipWriter};

#[derive(Clone)]
struct TestVersion {
    game_dir: PathBuf,
}

impl VersionInfo for TestVersion {
    type LoaderType = ();
    fn name(&self) -> &str {
        "mira26"
    }
    fn loader_version(&self) -> &str {
        "21.1.226"
    }
    fn minecraft_version(&self) -> &str {
        "1.21.1"
    }
    fn game_dirs(&self) -> &Path {
        &self.game_dir
    }
    fn java_dirs(&self) -> &Path {
        &self.game_dir
    }
    fn loader(&self) -> &Self::LoaderType {
        &()
    }
}

struct Fixture {
    _directory: TempDir,
    context: ProcessorContext,
    metadata: NeoForgeMetaData,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let game_dir = directory.path().join("instance with spaces");
        std::fs::create_dir_all(&game_dir).unwrap();
        let installer_path = directory.path().join("installer.jar");
        let mut archive = ZipWriter::new(File::create(&installer_path).unwrap());
        archive
            .start_file("data/client.lzma", SimpleFileOptions::default())
            .unwrap();
        archive.write_all(b"client patches").unwrap();
        archive.finish().unwrap();

        let metadata: NeoForgeMetaData = serde_json::from_value(serde_json::json!({
            "spec": 1, "profile": "NeoForge", "version": "21.1.226", "icon": "",
            "minecraft": "1.21.1", "json": "/version.json", "logo": "", "welcome": "",
            "mirrorList": "", "serverJarPath": "",
            "data": {
                "ROOT": {"client": "/data/missing-root", "server": ""},
                "BINPATCH": {"client": "/data/client.lzma", "server": "/data/server.lzma"},
                "MC_SLIM": {"client": "[net.minecraft:client:1.21.1:slim]", "server": ""},
                "MC_EXTRA": {"client": "[net.minecraft:client:1.21.1:extra]", "server": ""},
                "MERGED_MAPPINGS": {"client": "[net.neoforged:neoform:1.21.1:mappings-merged@txt]", "server": ""}
            },
            "processors": [], "libraries": []
        }))
        .unwrap();
        let context = ProcessorContext::new(
            &TestVersion { game_dir },
            installer_path,
            PathBuf::from("java"),
            &metadata,
        );
        Self {
            _directory: directory,
            context,
            metadata,
        }
    }

    fn cache_maven(&self, coordinate: &str) -> String {
        let path = self.context.resolve_maven_path(coordinate).unwrap();
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, b"cached").unwrap();
        path
    }
}

#[tokio::test]
async fn unix_paths_are_not_extracted_even_when_the_file_does_not_exist() {
    let mut fixture = Fixture::new();
    fixture
        .context
        .prepare_installer_resources(&fixture.metadata)
        .await
        .unwrap();
    for path in [
        "/home/user/Mira Labs/mira26.jar",
        "/Users/user/Mira Labs/mira26.jar",
    ] {
        fixture
            .context
            .data
            .insert("MINECRAFT_JAR".to_string(), path.to_string());
        assert_eq!(
            resolve_processor_argument(&fixture.context, "{MINECRAFT_JAR}")
                .await
                .unwrap(),
            path
        );
        assert_eq!(
            resolve_processor_argument(&fixture.context, path)
                .await
                .unwrap(),
            path
        );
    }
    for key in ["ROOT", "LIBRARY_DIR", "INSTALLER"] {
        let expected = &fixture.context.data[key];
        assert_eq!(
            resolve_processor_argument(&fixture.context, &format!("{{{key}}}"))
                .await
                .unwrap(),
            *expected
        );
    }
    let output = format!("{}/new/output.jar", fixture.context.data["ROOT"]);
    assert_eq!(
        resolve_processor_argument(&fixture.context, "{ROOT}/new/output.jar")
            .await
            .unwrap(),
        output
    );
}

#[tokio::test]
async fn windows_drive_and_unc_paths_are_preserved() {
    let mut fixture = Fixture::new();
    fixture
        .context
        .prepare_installer_resources(&fixture.metadata)
        .await
        .unwrap();
    for path in [
        r"C:\Users\Player Name\Miratopia\mira26.jar",
        r"\\server\games\mira26.jar",
        "C:/Games/Mira Labs/mira26.jar",
    ] {
        for key in ["ROOT", "LIBRARY_DIR", "INSTALLER", "MINECRAFT_JAR"] {
            fixture
                .context
                .data
                .insert(key.to_string(), path.to_string());
            assert_eq!(
                resolve_processor_argument(&fixture.context, &format!("{{{key}}}"))
                    .await
                    .unwrap(),
                path
            );
        }
    }
}

#[tokio::test]
async fn embedded_client_patch_is_extracted_and_passed_as_a_local_file() {
    let mut fixture = Fixture::new();
    fixture
        .context
        .prepare_installer_resources(&fixture.metadata)
        .await
        .unwrap();
    let extracted = resolve_processor_argument(&fixture.context, "{BINPATCH}")
        .await
        .unwrap();
    assert_eq!(std::fs::read(&extracted).unwrap(), b"client patches");
    assert!(Path::new(&extracted).starts_with(&fixture.context.libraries_dir));
    // The server resource is deliberately absent; client installation must not read it.
    assert_eq!(
        resolve_processor_argument(&fixture.context, "{SIDE}")
            .await
            .unwrap(),
        "client"
    );
}

#[tokio::test]
async fn missing_embedded_resource_still_reports_an_error() {
    let mut fixture = Fixture::new();
    fixture.metadata.data.get_mut("BINPATCH").unwrap().client = "/data/missing.lzma".to_string();
    let error = fixture
        .context
        .prepare_installer_resources(&fixture.metadata)
        .await
        .unwrap_err();
    assert!(
        matches!(error, QueryError::MissingField { field } if field == "data/missing.lzma in installer JAR")
    );
}

#[tokio::test]
async fn jarsplitter_arguments_resolve_local_jar_maven_classifiers_and_extensions() {
    let mut fixture = Fixture::new();
    let slim = fixture.cache_maven("net.minecraft:client:1.21.1:slim");
    let extra = fixture.cache_maven("net.minecraft:client:1.21.1:extra");
    let mappings = fixture.cache_maven("net.neoforged:neoform:1.21.1:mappings-merged@txt");
    fixture
        .context
        .prepare_installer_resources(&fixture.metadata)
        .await
        .unwrap();
    let mut args = Vec::new();
    for arg in [
        "--input",
        "{MINECRAFT_JAR}",
        "--slim",
        "{MC_SLIM}",
        "--extra",
        "{MC_EXTRA}",
        "--srg",
        "{MERGED_MAPPINGS}",
    ] {
        args.push(
            resolve_processor_argument(&fixture.context, arg)
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        args,
        vec![
            "--input".to_string(),
            fixture.context.data["MINECRAFT_JAR"].clone(),
            "--slim".to_string(),
            slim,
            "--extra".to_string(),
            extra,
            "--srg".to_string(),
            mappings.clone()
        ]
    );
    assert_eq!(
        resolve_processor_argument(
            &fixture.context,
            "[net.neoforged:neoform:1.21.1:mappings-merged@txt]"
        )
        .await
        .unwrap(),
        mappings
    );
    assert!(mappings.ends_with("neoform-1.21.1-mappings-merged.txt"));
}

#[tokio::test]
async fn installer_metadata_cannot_reclassify_builtin_paths() {
    let mut fixture = Fixture::new();
    let expected = fixture.context.game_dir.to_string_lossy().into_owned();
    assert_eq!(
        fixture.context.data["MINECRAFT_JAR"],
        fixture
            .context
            .game_dir
            .join("mira26.jar")
            .to_string_lossy()
    );
    fixture.metadata.data.insert(
        "ROOT".to_string(),
        super::super::neoforge_metadata::DataEntry {
            client: "/data/missing-root".to_string(),
            server: String::new(),
        },
    );
    fixture
        .context
        .prepare_installer_resources(&fixture.metadata)
        .await
        .unwrap();
    assert_eq!(
        resolve_processor_argument(&fixture.context, "{ROOT}")
            .await
            .unwrap(),
        expected
    );
}
