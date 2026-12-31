package org.grinsight.fly;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/**
 * The copy the wallet renews by itself (ADR-080), on its way from the app's
 * private files into the folder the owner chose once. The wallet process has
 * sealed and checked the file; here only its framing is looked at. No Android
 * class is used, so that all of it runs in a test on a computer.
 */
final class CopyFolder {
    private CopyFolder() {}

    /** The private folder of the copies, inside the app's files. */
    static final String PRIVATE = "copies";
    static final String NAME = "GrinSight-copy-[0-9a-f]{8}\\.gst";
    private static final long MOST = (64L << 20) + 78;

    /** One folder of a document provider. An id names a document in it. */
    interface Place {
        /** Null: there is no document of this name. */
        String find(String name) throws IOException;
        String create(String name) throws IOException;
        InputStream read(String id) throws IOException;
        OutputStream write(String id) throws IOException;
        boolean renames(String id) throws IOException;
        /** The id after it, which may be another one. */
        String rename(String id, String name) throws IOException;
        void delete(String id) throws IOException;
    }

    /** The folder one copy goes to, and how to call it. */
    static final class Note {
        final String tree;
        final String label;

        Note(String tree, String label) {
            this.tree = tree;
            this.label = label;
        }

        static Path path(Path folder, String name) { return folder.resolve(name + ".tree"); }

        static Note read(Path folder, String name) {
            List<String> lines = lines(path(folder, name));
            return lines.size() < 2 || lines.get(0).isEmpty() ? null : new Note(lines.get(0), lines.get(1));
        }

        void write(Path folder, String name) throws IOException {
            replace(path(folder, name), tree + "\n" + label.replaceAll("\\p{Cntrl}", " ") + "\n");
        }
    }

    /**
     * What this wallet has put into any folder, the newest first. It outlives
     * the choice of a folder: the same one may be chosen again, and what lies
     * there is still the wallet's own.
     */
    private static final class Sums {
        private static final int KEPT = 32;
        private static final String WRITING = "writing ";
        private final Path path;
        private final List<String> all;

        Sums(Path folder, String name) {
            path = folder.resolve(name + ".sums");
            all = new ArrayList<>(lines(path));
        }

        boolean wrote(String sum) { return all.contains(sum); }

        /** A document of this name was begun and never finished: whatever is in it is ours. */
        boolean writing(String name) { return all.contains(WRITING + name); }

        void begin(String name) throws IOException {
            all.add(0, WRITING + name);
            save();
        }

        /** Known from here on, and nothing is being written any more. */
        void add(String sum) throws IOException {
            if (!all.isEmpty() && all.get(0).equals(sum)) return;
            all.removeIf(line -> line.equals(sum) || line.startsWith(WRITING));
            all.add(0, sum);
            while (all.size() > KEPT) all.remove(all.size() - 1);
            save();
        }

        private void save() throws IOException { replace(path, String.join("\n", all) + "\n"); }
    }

    private static List<String> lines(Path path) {
        try {
            return Files.size(path) > 8192 ? Collections.emptyList() : Files.readAllLines(path, StandardCharsets.UTF_8);
        } catch (IOException | RuntimeException absent) {
            return Collections.emptyList();
        }
    }

    /** How often a copy is carried again that lies in its place, in case it was removed there. */
    private static final long AGAIN = 24 * 60 * 60 * 1000L;

    /** Whether there is something to do without a new copy: it did not get there, or that was long ago. */
    static boolean due(Path folder, String name, long now) {
        List<String> said = lines(folder.resolve(name + ".state"));
        String[] words = said.isEmpty() ? new String[0] : said.get(0).split(" ");
        if (words.length < 2 || !words[0].equals("ok")) return true;
        try {
            long at = Long.parseLong(words[1]);
            return now < at || now - at >= AGAIN;
        } catch (NumberFormatException damaged) {
            return true;
        }
    }

    /**
     * The window reads it: {@code ok}, {@code gone}, {@code foreign} or
     * {@code failed}, and the time in milliseconds: of the last success, or
     * since when there has been none.
     */
    static void say(Path folder, String name, String word, long now) {
        Path path = folder.resolve(name + ".state");
        long since = now;
        List<String> before = lines(path);
        String[] words = before.isEmpty() ? new String[0] : before.get(0).split(" ");
        if (!word.equals("ok") && words.length == 2 && !words[0].equals("ok")) {
            try { since = Math.min(now, Long.parseLong(words[1])); } catch (NumberFormatException ignored) { /* from now on */ }
        }
        try {
            replace(path, word + " " + since);
        } catch (IOException ignored) {
            // The window shows the state before it; the next round says it again.
        }
    }

    private static void replace(Path path, String text) throws IOException {
        Path next = path.resolveSibling(path.getFileName() + ".next");
        Files.write(next, text.getBytes(StandardCharsets.UTF_8));
        Files.move(next, path, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
    }

    /**
     * Put the private copy into the chosen folder. The document that is there
     * goes only after the new one beside it was read back whole, and only if
     * it is one this wallet wrote. Where documents cannot be renamed, two
     * names take turns.
     */
    static String put(Path folder, String name, Place place) {
        if (!name.matches(NAME)) return "gone";
        try {
            Path file = folder.resolve(name);
            if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)) return "failed";
            Sums sums = new Sums(folder, name);
            String sum = sum(Files.newInputStream(file), true);
            String part = name + ".part";
            String second = name.replace(".gst", "-2.gst");
            String there = finished(place, sums, name);
            String other = finished(place, sums, second);
            String beside = place.find(part);
            if (there == null && beside != null && sums.wrote(sum(place.read(beside), false)) && place.renames(beside)) {
                // cut between the two last steps: what stands beside is whole
                there = place.rename(beside, name);
                beside = null;
            }
            if (beside != null) place.delete(beside);
            String old = there == null ? null : sum(place.read(there), false);
            String turn = other == null ? null : sum(place.read(other), false);
            // a document of the owner under the second name is not looked at again
            boolean taken = turn != null && !sums.wrote(turn);
            if (taken) other = null;
            if (sum.equals(old) || other != null && sum.equals(turn)) {
                sums.add(sum);
                if (sum.equals(old)) {
                    if (other != null) place.delete(other);
                } else if (there != null && sums.wrote(old)) {
                    place.delete(there);
                }
                return "ok";
            }
            // an empty one is ours too: some providers make it so before it is written
            if (old != null && !sums.wrote(old) && !old.equals(EMPTY)) return "foreign";
            String made = place.create(part);
            if (made == null) return "failed";
            if (!place.renames(made)) {
                place.delete(made);
                if (there != null && taken) return "foreign";
                String target = there == null ? name : second;
                if (there != null && other != null) {
                    // both are ours and older: the first name is free again after this
                    place.delete(other);
                    other = null;
                }
                sums.begin(target);
                made = place.create(target);
                if (made == null) return "failed";
                if (!copied(file, place, made, sum)) {
                    place.delete(made);
                    return "failed";
                }
                sums.add(sum);
                if (there != null) place.delete(there);
                if (other != null) place.delete(other);
                return "ok";
            }
            if (!copied(file, place, made, sum)) {
                place.delete(made);
                return "failed";
            }
            // known as ours from here on, whichever step comes last
            sums.add(sum);
            if (there != null) place.delete(there);
            if (place.rename(made, name) == null) return "failed";
            if (other != null) place.delete(other);
            return "ok";
        } catch (SecurityException refused) {
            return "gone";
        } catch (IOException | RuntimeException unavailable) {
            return "failed";
        }
    }

    /** The document of this name; one that was begun and cut off is taken away. */
    private static String finished(Place place, Sums sums, String name) throws IOException {
        String id = place.find(name);
        if (id == null || !sums.writing(name) || sums.wrote(sum(place.read(id), false))) return id;
        place.delete(id);
        return null;
    }

    private static boolean copied(Path file, Place place, String id, String sum) throws IOException {
        try (InputStream from = Files.newInputStream(file, LinkOption.NOFOLLOW_LINKS); OutputStream to = place.write(id)) {
            if (to == null) return false;
            byte[] block = new byte[64 * 1024];
            for (int n; (n = from.read(block)) > 0; ) to.write(block, 0, n);
        }
        return sum.equals(sum(place.read(id), true));
    }

    private static final String EMPTY = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    /** {@code framed}: a file of the wallet begins as one; anything else is not carried out. */
    private static String sum(InputStream source, boolean framed) throws IOException {
        try (InputStream in = source) {
            if (in == null) throw new IOException("no stream");
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] mark = "GrinSight-Move-1\2".getBytes(StandardCharsets.US_ASCII);
            byte[] block = new byte[64 * 1024];
            long size = 0;
            for (int n; (n = in.read(block)) > 0; size += n) {
                for (int i = 0; framed && i < n && size + i < mark.length; i++) {
                    if (block[i] != mark[(int) size + i]) throw new IOException("not a copy");
                }
                if (size + n > MOST) throw new IOException("too large");
                digest.update(block, 0, n);
            }
            if (framed && size <= 78) throw new IOException("not a copy");
            StringBuilder hex = new StringBuilder(64);
            for (byte b : digest.digest()) hex.append(String.format("%02x", b));
            return hex.toString();
        } catch (NoSuchAlgorithmException impossible) {
            throw new IOException(impossible);
        }
    }
}
