//! Conversion boundaries between file-local definitions, global definitions and code.

use super::*;

pub(super) fn project(sources: &[&str]) -> Project {
    let directory = tempfile::tempdir().unwrap();
    let mut project = Project {
        files: Vec::new(),
        sources: Vec::new(),
        facts: Vec::new(),
        names: Vec::new(),
        root_names: Vec::new(),
        files_by_name: FxHashMap::default(),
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
        project.root_names.push(None);
    }
    project
}

#[test]
fn file_local_global_and_code_boundaries() {
    let project = project(&[
        "",
        "def first(): pass\n",
        "",
        "class Outer:\n    def method(self):\n        def nested(): pass\n",
        "",
    ]);
    for file in [0, 2, 4].map(FileId::new) {
        assert_eq!(project.ids_of_file(file).len(), 0);
        assert!(project.file_definitions(file).is_empty());
        assert_eq!(project.restored_id(file, 0), None);
    }
    let mut codes = FxHashSet::default();
    for file in (0..project.files.len()).map(FileId::new) {
        let code = project.code(file, None);
        assert!(codes.insert(code));
        assert_eq!(project.function_of(code), None);
        assert_eq!(project.file_of_code(code), file);
        for (local, id) in project.ids_of_file(file).enumerate() {
            let index = Index::new(local);
            assert_eq!(project.id(file, index), id);
            assert_eq!(project.local_index(id), index);
            assert_eq!(project.restored_id(file, local), Some(id));
            if project.definitions[id.get()].kind.is_function() {
                let code = project.code(file, Some(index));
                assert!(codes.insert(code));
                assert_eq!(project.function_code(id), code);
                assert_eq!(project.function_of(code), Some(id));
                assert_eq!(project.file_of_code(code), file);
                assert!(code.get() < project.code_count());
            }
        }
        assert_eq!(
            project.restored_id(file, project.ids_of_file(file).len()),
            None
        );
        assert_eq!(project.restored_id(file, usize::MAX), None);
    }
    assert_eq!(project.restored_id(FileId::new(5), 0), None);
    let class = project.id(FileId::new(3), Index::new(0));
    let method = project.id(FileId::new(3), Index::new(1));
    assert_eq!(project.class_of(method), Some(class));
}
