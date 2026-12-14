from marshmallow import fields


# Marshmallow calls the methods of a field class that serialize and deserialize a value.
class Upper(fields.String):
    default_error_messages = {"invalid": "Not a string."}

    def _serialize(self, value, attr, obj, **kwargs):
        return value.upper()

    def _deserialize(self, value, attr, data, **kwargs):
        return value.lower()

    def helper(self):  # expect: 9 [unused-method]
        return self


# A function that returns a field makes one.
def padded(width):
    return fields.String(metadata={"width": width})


# Not a field.
def plain(width):
    return width
