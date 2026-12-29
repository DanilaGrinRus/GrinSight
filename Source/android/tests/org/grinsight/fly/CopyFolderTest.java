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

    private static String put(Path folder, Fake place) { return CopyFolder.put(folder, NAME, place); }

    private static boolean only(Fake place, String inside) {
        return place.documents.size() == 1 && java.util.Arrays.equals(place.documents.values().iterator().next(), copy(inside));
    }

    /** Cut at every step: some whole copy is always there, and the next round ends well. */
    private static void cut(Path folder, Path file, Fake place, String before) throws Exception {
        for (int cut = 0; cut < 9; cut++) {
            Files.write(file, copy("next" + cut));
            place.left = cut;
            String word = put(folder, place);
            place.left = Integer.MAX_VALUE;
            boolean whole = false;
            for (byte[] one : place.documents.values()) {
                String text = new String(one, StandardCharsets.US_ASCII);
                whole |= text.endsWith("-" + before) || text.matches("(?s).*next[0-9]");
            }
            check(whole, "nothing whole after " + cut + " renames " + place.renames);
            check(word.equals("failed") || word.equals("ok"), word);
            check(put(folder, place).equals("ok") && only(place, "next" + cut), "after cut " + cut + " renames " + place.renames);
        }
    }

    public static void main(String[] args) throws Exception {
        Path folder = Files.createTempDirectory("copies");
        Path file = folder.resolve(NAME);
        Fake place = new Fake();
        check(CopyFolder.Note.read(folder, NAME) == null, "no folder was chosen");
        new CopyFolder.Note("content://x/tree/1", "Docu\nments").write(folder, NAME);
        check(CopyFolder.Note.read(folder, NAME).label.equals("Docu ments"), "one line");
        check(put(folder, place).equals("failed"), "no copy yet");
        Files.write(file, copy("one"));
        check(put(folder, place).equals("ok") && holds(place, "one") && only(place, "one"), "first");
        cut(folder, file, place, "one");
        check(holds(place, "next8"), "under its own name");

        // what was read back is not what was written: the old one stays
        Files.write(file, copy("spoiled"));
        place.spoils = true;
        check(put(folder, place).equals("failed") && holds(place, "next8"), "spoiled");
        place.spoils = false;

        // a file of the owner under that name is left alone
        Fake other = new Fake();
        other.documents.put(NAME, "notes of the owner".getBytes(StandardCharsets.US_ASCII));
        check(put(folder, other).equals("foreign") && other.documents.get(NAME).length == 18, "foreign");

        // the folder before is chosen again, or this one after a stop: what lies there is ours
        new CopyFolder.Note("content://x/tree/2", "Other").write(folder, NAME);
        Fake second = new Fake();
        check(put(folder, second).equals("ok") && holds(second, "spoiled"), "another folder");
        Files.delete(CopyFolder.Note.path(folder, NAME));
        new CopyFolder.Note("content://x/tree/1", "Documents").write(folder, NAME);
        Files.write(file, copy("resealed"));
        check(put(folder, place).equals("ok") && only(place, "resealed"), "the first folder again");

        // a provider that cannot rename: two names take turns, never a half of the only copy
        Fake plain = new Fake();
        plain.renames = false;
        for (String inside : new String[] {"a", "b", "c"}) {
            Files.write(file, copy(inside));
            check(put(folder, plain).equals("ok") && only(plain, inside), "in turns " + inside);
        }
        cut(folder, file, plain, "c");
        plain.documents.clear();
        plain.documents.put(NAME, copy("next8"));
        plain.documents.put(NAME.replace(".gst", "-2.gst"), "notes".getBytes(StandardCharsets.US_ASCII));
        Files.write(file, copy("d"));
        check(put(folder, plain).equals("foreign") && plain.documents.size() == 2 && holds(plain, "next8"), "the second name is taken");
        plain.documents.remove(NAME.replace(".gst", "-2.gst"));

        // nothing but a sealed copy leaves the private folder
        Files.write(file, "GrinSight-Move-1\1 a file with a password, and long enough to pass the length".getBytes(StandardCharsets.US_ASCII));
        check(put(folder, plain).equals("failed") && only(plain, "next8"), "only copies");
        check(CopyFolder.put(folder, "../" + NAME, plain).equals("gone"), "a name only");

        // the time is of the last success, or since when there has been none
        Path state = folder.resolve(NAME + ".state");
        check(CopyFolder.due(folder, NAME, 5), "nothing is known");
        String[][] rounds = {{"ok", "100", "ok 100"}, {"failed", "200", "failed 200"}, {"gone", "300", "gone 200"}, {"failed", "50", "failed 50"}, {"ok", "400", "ok 400"}};
        for (String[] round : rounds) {
            CopyFolder.say(folder, NAME, round[0], Long.parseLong(round[1]));
            check(new String(Files.readAllBytes(state), StandardCharsets.US_ASCII).equals(round[2]), round[2]);
            check(CopyFolder.due(folder, NAME, 1000) != round[0].equals("ok"), "due after " + round[2]);
        }
        check(CopyFolder.due(folder, NAME, 400 + 24 * 60 * 60 * 1000L) && CopyFolder.due(folder, NAME, 10), "once a day, and after the clock went back");
    }
}
