class Model:  # expect: 7 [unused-class]
    def read_through_installed_package(self):
        pass

    def unused(self):  # expect: 9 [unused-method] transitive
        pass
