import Foundation

/// Copy the answer before returning to Rust. NSNull distinguishes a present null from a missing
/// field or a failed read. NSNumber keeps the exact integer and the casts used by the models.
private extension NoriText {
    var string: String { String(decoding: UnsafeBufferPointer(start: bytes, count: len), as: UTF8.self) }
}

private extension NoriField {
    func copyValue() -> Any? {
        switch kind {
        case NORI_VALUE_NULL: return NSNull()
        case NORI_VALUE_BOOL: return NSNumber(value: data.boolean)
        case NORI_VALUE_SIGNED: return NSNumber(value: data.integer)
        case NORI_VALUE_UNSIGNED: return NSNumber(value: data.natural)
        case NORI_VALUE_REAL: return NSNumber(value: data.real)
        case NORI_VALUE_STRING: return data.text.string
        case NORI_VALUE_ARRAY:
            var array = [Any]()
            array.reserveCapacity(data.children.count)
            let ok = withUnsafeMutablePointer(to: &array) { out in
                nori_ios_children(data.children.node, out) { context, _, field in
                    guard let context, let value = field.copyValue() else { return false }
                    context.assumingMemoryBound(to: [Any].self).pointee.append(value)
                    return true
                }
            }
            return ok ? array : nil
        case NORI_VALUE_OBJECT:
            var object = [String: Any](minimumCapacity: data.children.count)
            let ok = withUnsafeMutablePointer(to: &object) { out in
                nori_ios_children(data.children.node, out) { context, key, field in
                    guard let context, let value = field.copyValue() else { return false }
                    context.assumingMemoryBound(to: [String: Any].self).pointee[key.string] = value
                    return true
                }
            }
            return ok ? object : nil
        default: return nil
        }
    }
}

func borrowedValue(_ answer: OpaquePointer) -> Any? {
    nori_ios_value(answer).copyValue()
}

func takenValue(_ answer: OpaquePointer?) -> Any? {
    guard let answer else { return nil }
    defer { nori_ios_value_free(answer) }
    return borrowedValue(answer)
}

private extension String {
    func withText<T>(_ body: (NoriText) -> T) -> T {
        var text = self
        return text.withUTF8 { body(NoriText(bytes: $0.baseAddress, len: $0.count)) }
    }
}

/// A request owns its Swift data until sent. Rust copies text (including embedded
/// NULs) and allocates one tree, filling each child before its parent changes.
enum Input {
    case null, bool(Bool), signed(Int64), unsigned(UInt64), real(Double), text(String)
    case array([Input]), object([String: Input])

    static func int(_ value: Int) -> Input { .signed(Int64(value)) }

    /// Pass the result directly to a consuming library call.
    func owned() -> OpaquePointer? { insert(into: nil, key: NoriText()) }

    /// Append the tag in Rust to avoid copying the Swift fields dictionary on every request.
    static func request(_ name: String, fields: [String: Input]) -> OpaquePointer? {
        guard let root = Input.object(fields).owned() else { return nil }
        if "ask".withText({ Input.text(name).insert(into: root, key: $0) }) != nil { return root }
        nori_ios_value_free(root)
        return nil
    }

    private func insert(into parent: OpaquePointer?, key: NoriText) -> OpaquePointer? {
        var field = NoriField()
        switch self {
        case .null: field.kind = NORI_VALUE_NULL
        case .bool(let b): field.kind = NORI_VALUE_BOOL; field.data.boolean = b
        case .signed(let i): field.kind = NORI_VALUE_SIGNED; field.data.integer = i
        case .unsigned(let u): field.kind = NORI_VALUE_UNSIGNED; field.data.natural = u
        case .real(let f): field.kind = NORI_VALUE_REAL; field.data.real = f
        case .text(let s):
            field.kind = NORI_VALUE_STRING
            return s.withText { field.data.text = $0; return nori_ios_input(parent, key, field) }
        case .array(let values): field.kind = NORI_VALUE_ARRAY; field.data.children.count = values.count
        case .object: field.kind = NORI_VALUE_OBJECT
        }
        guard let node = nori_ios_input(parent, key, field) else { return nil }
        let filled: Bool
        switch self {
        case .array(let values): filled = values.allSatisfy { $0.insert(into: node, key: NoriText()) != nil }
        case .object(let fields):
            filled = fields.allSatisfy { name, value in
                name.withText { value.insert(into: node, key: $0) != nil }
            }
        default: return node
        }
        if !filled, parent == nil { nori_ios_value_free(node) }
        return filled ? node : nil
    }
}
