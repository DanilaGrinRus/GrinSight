package org.grinsight.fly;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Map;
import java.util.TreeMap;

/** A copy reaches the chosen folder whole, or the one before it stays. */
public final class CopyFolderTest {
    private static final String NAME = "GrinSight-copy-0a1b2c3d.gst";

    private static final class Fake implements CopyFolder.Place {
        final Map<String, byte[]> documents = new TreeMap<>();
        boolean renames = true;
        /** Fails at this step, counted down; the process ends there. */
        int left = Integer.MAX_VALUE;
        boolean spoils;

        void step() throws IOException { if (left-- <= 0) throw new IOException("cut"); }

        public String find(String name) { return documents.containsKey(name) ? name : null; }
        public String create(String name) throws IOException { step(); documents.put(name, new byte[0]); return name; }
        public InputStream read(String id) { return new ByteArrayInputStream(documents.get(id)); }
        public OutputStream write(String id) {
            return new ByteArrayOutputStream() {
                @Override public void close() throws IOException {
                    byte[] all = toByteArray();
                    if (left == 0) { documents.put(id, java.util.Arrays.copyOf(all, all.length / 2)); }
                    step();
                    if (spoils) all[40] ^= 1;
                    documents.put(id, all);
                }
            };
        }
        public boolean renames(String id) { return renames; }
        public String rename(String id, String name) throws IOException { step(); documents.put(name, documents.remove(id)); return name; }
        public void delete(String id) throws IOException { step(); documents.remove(id); }
    }

    private static byte[] copy(String inside) {
        return ("GrinSight-Move-1\2" + new String(new char[90]).replace('\0', '-') + inside).getBytes(StandardCharsets.US_ASCII);
    }

    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static boolean holds(Fake place, String inside) { return java.util.Arrays.equals(place.documents.get(NAME), copy(inside)); }

    public static void main(String[] args) throws Exception {
        Path folder = Files.createTempDirectory("copies");
        Path file = folder.resolve(NAME);
        Fake place = new Fake();
        Files.write(file, copy("one"));
        check(CopyFolder.put(folder, NAME, place, 5).equals("gone") && place.documents.isEmpty(), "no folder was chosen");
        new CopyFolder.Note("content://x/tree/1", "Docu\nments", "").write(folder, NAME);
        check(CopyFolder.Note.read(folder, NAME).label.equals("Docu ments"), "one line");
        check(CopyFolder.put(folder, NAME, place, 5).equals("ok 5") && holds(place, "one") && place.documents.size() == 1, "first");

        // cut at every step: some whole copy is always there, and the next round ends well
        for (int cut = 0; cut < 6; cut++) {
            Files.write(file, copy("next" + cut));
            place.left = cut;
            String word = CopyFolder.put(folder, NAME, place, 6);
            place.left = Integer.MAX_VALUE;
            boolean whole = false;
            for (byte[] one : place.documents.values()) {
                String text = new String(one, StandardCharsets.US_ASCII);
                whole |= text.endsWith("one") || text.matches("(?s).*next[0-9]");
            }
            check(whole, "nothing whole after " + cut);
            check(word.equals("failed") || holds(place, "next" + cut), word);
            check(CopyFolder.put(folder, NAME, place, 7).equals("ok 7") && holds(place, "next" + cut) && place.documents.size() == 1, "after cut " + cut);
        }

        // what was read back is not what was written: the old one stays
        Files.write(file, copy("spoiled"));
        place.spoils = true;
        check(CopyFolder.put(folder, NAME, place, 8).equals("failed") && holds(place, "next5"), "spoiled");
        place.spoils = false;

        // a file of the owner under that name is left alone
        Fake other = new Fake();
        other.documents.put(NAME, "notes of the owner".getBytes(StandardCharsets.US_ASCII));
        new CopyFolder.Note("content://x/tree/2", "Other", "").write(folder, NAME);
        check(CopyFolder.put(folder, NAME, other, 9).equals("foreign") && other.documents.get(NAME).length == 18, "foreign");

        // a provider that cannot rename writes in place
        Fake plain = new Fake();
        plain.renames = false;
        for (String inside : new String[] {"a", "b"}) {
            Files.write(file, copy(inside));
            check(CopyFolder.put(folder, NAME, plain, 10).equals("ok 10") && holds(plain, inside) && plain.documents.size() == 1, "in place");
        }

        // nothing but a sealed copy leaves the private folder
        Files.write(file, "GrinSight-Move-1\1 a file with a password, and long enough to pass the length".getBytes(StandardCharsets.US_ASCII));
        check(CopyFolder.put(folder, NAME, plain, 11).equals("failed") && holds(plain, "b"), "only copies");
        check(CopyFolder.put(folder, "../" + NAME, plain, 11).equals("gone"), "a name only");
        CopyFolder.say(folder, NAME, "ok 11");
        check(new String(Files.readAllBytes(folder.resolve(NAME + ".state")), StandardCharsets.US_ASCII).equals("ok 11"), "state");
    }
}
