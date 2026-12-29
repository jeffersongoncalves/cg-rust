; Own query: the one shipped with tree-sitter-php misses `new Foo`, `foo()`, `Foo::bar()`
; scopes, type hints, `extends`, `use` imports, enums and constants.
(interface_declaration name: (name) @name) @definition.interface
(trait_declaration name: (name) @name) @definition.trait
(class_declaration name: (name) @name) @definition.class
(enum_declaration name: (name) @name) @definition.enum
(function_definition name: (name) @name) @definition.function
(method_declaration name: (name) @name) @definition.method
(property_element (variable_name (name) @name)) @definition.property
(const_element . (name) @name) @definition.constant
(enum_case name: (name) @name) @definition.case

(object_creation_expression [(name) @name (qualified_name (name) @name)]) @reference.new
(function_call_expression function: [(name) @name (qualified_name (name) @name)]) @reference.call
(member_call_expression name: (name) @name) @reference.call
(nullsafe_member_call_expression name: (name) @name) @reference.call
(scoped_call_expression name: (name) @name) @reference.call
(scoped_call_expression scope: [(name) @name (qualified_name (name) @name)]) @reference.class
(class_constant_access_expression [(name) @name (qualified_name (name) @name)]) @reference.constant
(named_type [(name) @name (qualified_name (name) @name)]) @reference.type
(base_clause [(name) @name (qualified_name (name) @name)]) @reference.extends
(class_interface_clause [(name) @name (qualified_name (name) @name)]) @reference.implements
(use_declaration [(name) @name (qualified_name (name) @name)]) @reference.trait
(namespace_use_clause [(name) @name (qualified_name (name) @name)]) @reference.import
(attribute [(name) @name (qualified_name (name) @name)]) @reference.attribute
