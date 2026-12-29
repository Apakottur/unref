//! A project made of sources, for the unit tests of the engine.

use super::*;

pub(super) fn project(sources: &[&str]) -> Project {
    let directory = tempfile::tempdir().unwrap();
    let mut project = Project {
        files: Vec::new(),
        sources: Vec::new(),
        facts: Vec::new(),
        names: Vec::new(),
        files_by_name: Arc::default(),
        definitions: Vec::new(),
        definition_files: Vec::new(),
        first_definition: Vec::new(),
    };
    for (file, source) in sources.iter().enumerate() {
        let path = directory.path().join(format!("module_{file}.py"));
        std::fs::write(&path, source).unwrap();
        let mut facts = crate::files::analyze_file(&path, None).unwrap();
        project.first_definition.push(project.definitions.len());
        project.definition_files.extend(std::iter::repeat_n(
            FileId::new(file),
            facts.definitions.len(),
        ));
        project.definitions.append(&mut facts.definitions);
        project.names.push(module_name(
            &path,
            &[directory.path().to_path_buf()],
            &Directories::default(),
        ));
        project.files.push(Arc::from(path.as_path()));
        project.sources.push(path);
        project.facts.push(facts);
    }
    project
}
