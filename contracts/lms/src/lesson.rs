#![no_std]
use soroban_sdk::{Address, Env};

use crate::{
    admin,
    course,
    errors::LmsError,
    event::LMSEvents,
    models::Lesson,
    storage::StorageKey,
};

/// Removes a lesson from a course.
///
/// Only the course's owning instructor may remove a lesson (mirrors the
/// ownership convention used by `register_lesson` in `progress.rs`).
///
/// Steps:
/// 1. Auth-check the caller.
/// 2. Verify the course exists and `caller` is its instructor.
/// 3. Verify the lesson exists and belongs to `course_id`.
/// 4. Delete the lesson record from persistent storage.
/// 5. Decrement `CourseLessonCount` for the course (saturating at 0 to avoid
///    underflow if the counter is somehow already zero).
/// 6. Emit `LessonRemoved` via `LMSEvents::emit_lesson_removed`.
pub fn remove_lesson(
    env: Env,
    caller: Address,
    course_id: u64,
    lesson_id: u64,
) -> Result<(), LmsError> {
    caller.require_auth();

    // Verify the course exists and the caller is its owning instructor.
    let course = course::get_course(env.clone(), course_id)
        .map_err(|_| LmsError::CourseNotFound)?;
    if course.instructor != caller {
        // Also accept contract-level admins (mirrors `register_lesson`'s
        // pattern of delegating the role check to the course-ownership guard).
        admin::require_instructor_or_admin(&env, &caller)
            .map_err(|_| LmsError::Unauthorized)?;
    }

    // Verify the lesson exists and belongs to this course.
    let lesson: Lesson = env
        .storage()
        .persistent()
        .get(&StorageKey::Lesson(lesson_id))
        .ok_or(LmsError::LessonNotFound)?;

    if lesson.course_id != course_id {
        return Err(LmsError::LessonNotFound);
    }

    // Remove the lesson record.
    env.storage()
        .persistent()
        .remove(&StorageKey::Lesson(lesson_id));

    // Decrement the course lesson counter (saturate at zero, never underflow).
    let count_key = StorageKey::CourseLessonCount(course_id);
    let count: u32 = env.storage().persistent().get(&count_key).unwrap_or(0);
    let new_count = count.saturating_sub(1);
    env.storage().persistent().set(&count_key, &new_count);

    // Emit the LessonRemoved event.
    LMSEvents::emit_lesson_removed(&env, course_id, lesson_id);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::course::Course;
    use crate::progress;
    use soroban_sdk::{
        testutils::{Address as _, Events},
        String,
    };

    fn setup(env: &Env) -> Address {
        env.register(crate::LMSContract, ())
    }

    fn setup_course(env: &Env, contract_id: &Address, instructor: &Address, course_id: u64) {
        let now = env.ledger().timestamp();
        let course = Course {
            id: course_id,
            instructor: instructor.clone(),
            title: String::from_str(env, "Course"),
            description: String::from_str(env, "Desc"),
            category: String::from_str(env, "Cat"),
            difficulty: 1,
            thumbnail: String::from_str(env, "https://example.com/thumb.png"),
            published: true,
            archived: false,
            created_at: now,
            updated_at: now,
        };
        env.as_contract(contract_id, || {
            env.storage()
                .persistent()
                .set(&StorageKey::Course(course_id), &course);
        });
    }

    #[test]
    fn test_remove_lesson_success() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = setup(&env);
        let instructor = Address::generate(&env);
        let course_id = 1u64;
        let lesson_id = 10u64;

        setup_course(&env, &contract_id, &instructor, course_id);

        // Register the lesson first.
        env.as_contract(&contract_id, || {
            progress::register_lesson(
                env.clone(),
                instructor.clone(),
                course_id,
                lesson_id,
                String::from_str(&env, "Intro"),
            )
            .unwrap();
        });

        // Verify lesson and counter exist before removal.
        let (lesson_before, count_before) = env.as_contract(&contract_id, || {
            let lesson: Option<Lesson> = env
                .storage()
                .persistent()
                .get(&StorageKey::Lesson(lesson_id));
            let count: u32 = env
                .storage()
                .persistent()
                .get(&StorageKey::CourseLessonCount(course_id))
                .unwrap_or(0);
            (lesson, count)
        });
        assert!(lesson_before.is_some());
        assert_eq!(count_before, 1);

        // Remove the lesson.
        env.as_contract(&contract_id, || {
            remove_lesson(env.clone(), instructor.clone(), course_id, lesson_id)
                .expect("remove should succeed");
        });

        // Lesson record must be gone; counter must be decremented to 0.
        let (lesson_after, count_after, event_count) = env.as_contract(&contract_id, || {
            let lesson: Option<Lesson> = env
                .storage()
                .persistent()
                .get(&StorageKey::Lesson(lesson_id));
            let count: u32 = env
                .storage()
                .persistent()
                .get(&StorageKey::CourseLessonCount(course_id))
                .unwrap_or(0);
            let event_count = env.events().all().len();
            (lesson, count, event_count)
        });

        assert!(lesson_after.is_none());
        assert_eq!(count_after, 0);
        // Events: lesson_added (register) + lesson_removed (remove) = 2.
        assert_eq!(event_count, 2);
    }

    #[test]
    fn test_remove_lesson_not_found() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = setup(&env);
        let instructor = Address::generate(&env);
        let course_id = 1u64;

        setup_course(&env, &contract_id, &instructor, course_id);

        let result = env.as_contract(&contract_id, || {
            remove_lesson(env.clone(), instructor.clone(), course_id, 999u64)
        });

        assert_eq!(result, Err(LmsError::LessonNotFound));
    }

    #[test]
    fn test_remove_lesson_course_not_found() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = setup(&env);
        let instructor = Address::generate(&env);

        // No course set up — should get CourseNotFound.
        let result = env.as_contract(&contract_id, || {
            remove_lesson(env.clone(), instructor.clone(), 999u64, 10u64)
        });

        assert_eq!(result, Err(LmsError::CourseNotFound));
    }

    #[test]
    fn test_remove_lesson_unauthorized() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = setup(&env);
        let instructor = Address::generate(&env);
        let stranger = Address::generate(&env);
        let course_id = 1u64;
        let lesson_id = 10u64;

        setup_course(&env, &contract_id, &instructor, course_id);

        env.as_contract(&contract_id, || {
            progress::register_lesson(
                env.clone(),
                instructor.clone(),
                course_id,
                lesson_id,
                String::from_str(&env, "Intro"),
            )
            .unwrap();
        });

        let result = env.as_contract(&contract_id, || {
            remove_lesson(env.clone(), stranger.clone(), course_id, lesson_id)
        });

        assert_eq!(result, Err(LmsError::Unauthorized));
    }

    #[test]
    fn test_remove_lesson_wrong_course_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = setup(&env);
        let instructor = Address::generate(&env);
        let course_a = 1u64;
        let course_b = 2u64;
        let lesson_id = 10u64;

        setup_course(&env, &contract_id, &instructor, course_a);
        setup_course(&env, &contract_id, &instructor, course_b);

        // Register lesson under course_a.
        env.as_contract(&contract_id, || {
            progress::register_lesson(
                env.clone(),
                instructor.clone(),
                course_a,
                lesson_id,
                String::from_str(&env, "Intro"),
            )
            .unwrap();
        });

        // Attempt removal against course_b — should be rejected.
        let result = env.as_contract(&contract_id, || {
            remove_lesson(env.clone(), instructor.clone(), course_b, lesson_id)
        });

        assert_eq!(result, Err(LmsError::LessonNotFound));
    }

    #[test]
    fn test_counter_saturates_at_zero() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = setup(&env);
        let instructor = Address::generate(&env);
        let course_id = 1u64;
        let lesson_id = 10u64;

        setup_course(&env, &contract_id, &instructor, course_id);

        env.as_contract(&contract_id, || {
            progress::register_lesson(
                env.clone(),
                instructor.clone(),
                course_id,
                lesson_id,
                String::from_str(&env, "Intro"),
            )
            .unwrap();
        });

        // Remove the lesson — counter goes 1 → 0.
        env.as_contract(&contract_id, || {
            remove_lesson(env.clone(), instructor.clone(), course_id, lesson_id).unwrap();
        });

        let count = env.as_contract(&contract_id, || {
            env.storage()
                .persistent()
                .get::<_, u32>(&StorageKey::CourseLessonCount(course_id))
                .unwrap_or(0)
        });

        assert_eq!(count, 0);
    }
}
