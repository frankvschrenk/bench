// bench.fs.ocr: Text aus einem Bild mit Apple Vision (de + en), Zeilen von oben nach unten.
//   bench-ocr <bild> [x y breite höhe]   – Ausschnitt in Bildpixeln, Ursprung oben links
import Foundation
import ImageIO
import Vision

let a = CommandLine.arguments
guard a.count == 2 || a.count == 6 else {
    FileHandle.standardError.write("Aufruf: bench-ocr <bild> [x y breite höhe]\n".data(using: .utf8)!)
    exit(2)
}
guard let quelle = CGImageSourceCreateWithURL(URL(fileURLWithPath: a[1]) as CFURL, nil),
      var bild = CGImageSourceCreateImageAtIndex(quelle, 0, nil) else {
    FileHandle.standardError.write("Bild nicht lesbar: \(a[1])\n".data(using: .utf8)!)
    exit(1)
}
if a.count == 6 {
    guard let x = Int(a[2]), let y = Int(a[3]), let b = Int(a[4]), let h = Int(a[5]),
          let teil = bild.cropping(to: CGRect(x: x, y: y, width: b, height: h)) else {
        FileHandle.standardError.write("Ausschnitt liegt nicht im Bild (\(bild.width)×\(bild.height))\n".data(using: .utf8)!)
        exit(1)
    }
    bild = teil
}
let anfrage = VNRecognizeTextRequest()
anfrage.recognitionLevel = .accurate
anfrage.recognitionLanguages = ["de-DE", "en-US"]
anfrage.usesLanguageCorrection = true
do {
    try VNImageRequestHandler(cgImage: bild).perform([anfrage])
} catch {
    FileHandle.standardError.write("Vision: \(error)\n".data(using: .utf8)!)
    exit(1)
}
// oben nach unten, in einer Zeile links nach rechts
let zeilen = (anfrage.results ?? []).sorted {
    abs($0.boundingBox.midY - $1.boundingBox.midY) > 0.01 ? $0.boundingBox.midY > $1.boundingBox.midY : $0.boundingBox.minX < $1.boundingBox.minX
}
for z in zeilen {
    if let t = z.topCandidates(1).first { print(t.string) }
}
